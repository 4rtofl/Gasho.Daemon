// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions of Antigravity that Gasho started (4rtofl/Gasho.Daemon#97). Each runs in a process of its own of the
// unchanged `agy acp` (the Agent Client Protocol, acp_rpc.rs), started in the session's folder; agy logs in by itself,
// and Gasho never reads its credentials. gasho-daemon keeps the sessions and what was said in them in
// antigravity-sessions.json: agy cannot be asked for a conversation without loading it, and loading it gives back
// neither its images nor its model. A session left alone, and every session after gasho-daemon restarts, has no
// process ("hibernated"); its next input starts one and goes on with `session/resume`.
//
// The same code runs Qwen Code's sessions (`qwen --acp`, 4rtofl/Gasho.Daemon#235), told apart by their Flavor: what
// differs between the two agents is said there, and nowhere else.
//
// What ACP has not, Gasho keeps by itself: a session's name (agy gives a title, kept as `title`), and removing a
// session, which leaves its conversation with agy (as Codex's does). agy offers no "allow from now on".
//
// With the setting acp-relay (4rtofl/Gasho.Daemon#350), agy runs as the child of a relay (acp_relay.rs) instead of
// gasho-daemon's: a session keeps the relay's name, and when gasho-daemon ends (detach_all) the relay goes on with the
// turn. gasho-daemon attaches to it again when it starts (load), whatever the setting says then, and the session goes
// on without hibernating: the turn under way by the prompt the gasho-daemon before sent, what agy asked by asking it
// again, and what agy said meanwhile as it comes. What the session needs of what agy said before (its configOptions,
// its commands, …) is kept with it. A relay whose session is gone, or that this gasho-daemon does not speak to, is
// stopped.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::Shared;
use gasho_protocol::{
    AgentDefault, AgentKind, AgentModel, AskedOption, AskedQuestion, BackgroundTask, BackgroundTaskKind, CodexLimits,
    CommandResult, ContextWindow, EffortLevel, HookEvent, Int, PastConversation, PermissionDecision,
    PermissionRequestInfo, QuestionAnswer, SandboxProblem, SessionInfo, SessionInfoHibernation, SessionParent,
    SessionPermissions, SessionProfile, SessionStatus, SkillInfo, SwitchField, TranscriptBlock, TranscriptEntry,
    TranscriptEntryCompaction, TranscriptEntryRole, TranscriptTurn, WaitingInput,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::acp_relay::{AgentCommand, AttachError, Attached, Relays};
use crate::acp_rpc::{AcpRpc, CloseOnDrop, Handler, Incoming, RpcError};
use crate::codex_acp::{ModeOption, narrows, permissions_of, widens};
use crate::codex_map::{TURN_ERROR, stringify_pretty};
use crate::codex_permissions::{NOT_CODEX, NOT_GIVEN, NOT_KEPT, NOT_NARROWED, NOT_OFFERED, OF_CHAT, OF_SUBTASK};
use crate::codex_sandbox::{self, Probed};
use crate::codex_sessions::{Folder, name_line};
use crate::dialogs::title_name;
use crate::g2::cards::{Cards, Order, is_check};
use crate::g2::simplify::{note, note_of, without_note};
use crate::launch::{Left, error, result, without};
use crate::log;
use crate::managed::random_uuid;
use crate::mcp::StartOptions;
use crate::orchestration::access::{Access, Subtask, asks_about_each};
use crate::orchestration::limits::{CODEX_ACP_SPENT, Hit, antigravity_hit, qwen_hit};
use crate::orchestration::{COLLECT, DELEGATE, MAX_ANSWER_SHOWN, RULE_TEXT, Switched, is_on_subtasks, not_given};
use crate::permissions::asked_questions;
use crate::session_args::{GashoMcp, Tools};
use crate::terminal::BoxFuture;
use crate::turns::{begun_by, turns_of};
use crate::util::{aside, at_stage, clip, iso_time, json_error, now_ms, shown};

/// How long starting agy, its initialize, and opening a conversation may take: session/new and session/load take about
/// 2 s.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the other requests may take; a turn (session/prompt) takes as long as it takes.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a listing of the past conversations is used again before agy is asked again.
const LIST_FRESH_MS: i64 = 60_000;
/// The entries kept of a session's conversation: the latest.
pub(crate) const MAX_ENTRIES: usize = 2000;
const MAX_TOOL: usize = 2000;
const MAX_SUMMARY: usize = 200;
/// The tool calls whose contents a session keeps for their permissions at once; the oldest goes first.
const MAX_CALLS: usize = 64;
/// What is kept of each of the outputs of a command after "!".
const MAX_SHELL: usize = 20_000;
/// The thinking levels as agy names them, lowest first ("xhigh" is its "Extra").
const LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];
/// Qwen Code's (its reasoning_effort), lowest first: "none" turns thinking off. Its "default" (the provider's own) is
/// no level of these: Gasho shows no effort for it.
const QWEN_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];
/// The thinking level that turns thinking off: only asked for by name, never the nearest to an effort level.
const NO_THINKING: &str = "none";
/// Qwen Code's thinking level that stands for none of its own (the provider's default).
const DEFAULT_LEVEL: &str = "default";

pub const NO_SESSION: &str = "このセッションは見つかりません。";
pub const NOT_WORKING: &str = "作業中ではありません。";
/// Why Plan and the orchestration tools were not switched.
const WORKING: &str = "作業中です。終わってから、もう一度切り替えてください。";
/// What a session of Antigravity tells when agy is not logged in (session/new's -32000 "Authentication required").
pub const LOGIN: &str =
    "Antigravity にログインしていません。working server の端末で agy acp --login を実行して、ログインしてください。";
/// What a session of Qwen Code tells when Qwen Code has no model to use (session/new's -32000 "Authentication required").
pub const QWEN_LOGIN: &str = "Qwen Code に使うモデルが設定されていません。working server の ~/.qwen/settings.json の modelProviders に、接続先とモデルを書いてください（書き方は gasho-daemon の docs/qwen-code.md）。";
/// What a session of Qwen Code tells when its model has no API key: session/new's -32000 with "Missing credentials".
/// gasho-daemon starts Qwen Code with a few variables only (managed::clean_env), so the key is read from Qwen Code's own
/// ~/.qwen/.env.
pub const QWEN_NO_KEY: &str = "Qwen Code の API キーが見つかりません。working server の ~/.qwen/.env に、~/.qwen/settings.json の envKey に書いた名前でキーを書いてください（書き方は gasho-daemon の docs/qwen-code.md）。";
const NO_ALWAYS: &str = "Antigravity には「今後も許可」がありません。「許可」か「拒否」で答えてください。";
const ANSWERED: &str = "この確認は、すでに答えが出ています。";
/// What a session in a relay says before its last turn read again (read_again), when the relay could not keep all that
/// the agent said while gasho-daemon was away.
pub const RELAY_READ_AGAIN: &str = "gasho-daemon が離れていたあいだのエージェントの出力の一部が、中継に取っておける量を超えたため、このターンを読み直しました。";

/// What a session in a relay says when the relay could not keep all that the agent said while gasho-daemon was away
/// (acp_relay.rs's `keep`), and the conversation cannot be read again.
pub const RELAY_GAP: &str = "gasho-daemon が離れていたあいだのエージェントの出力の一部は、中継に取っておける量を超えたため、この会話に入っていません。";

/// What differs between the agents these sessions run over ACP: Antigravity CLI and Qwen Code.
pub struct Flavor {
    pub kind: AgentKind,
    /// Its name for people, as the messages say it.
    pub name: &'static str,
    /// Its thinking levels, lowest first.
    pub levels: &'static [&'static str],
    /// What a session tells when the agent is not logged in (or, for Qwen Code, has no model): session/new's -32000.
    pub login: &'static str,
    /// The rule a conversation is started with goes in session/new's `_meta.antigravity.systemPrompt.append`, which
    /// agy keeps after session/resume; else it is given to `start` each time the agent starts (Qwen Code's
    /// --append-system-prompt).
    pub prompt_in_meta: bool,
    /// The mode (configOptions' category "mode") a session that is not a chat is put in once its conversation opens:
    /// agy's "auto" (4rtofl/Gasho.Epic#1033). agy opens a conversation in its "default", also on session/resume and
    /// session/load. None: the agent's own is left as it is.
    pub mode: Option<&'static str>,
    /// One process of the agent runs every session of an account (codex-acp), started once and ended when no session
    /// uses it; else each session has a process of its own, started in its folder.
    pub shared: bool,
    /// The rule goes in session/new's and session/load's `systemPrompt` (ACP's, append mode).
    pub system_prompt: bool,
    /// The agent offers "allow from now on" (an option of kind allow_always).
    pub always: bool,
    /// A conversation is opened again with session/load only, never session/resume.
    pub load: bool,
    /// The models are read before a conversation opens (session/options, when initialize offers it), and the model and
    /// thinking level a session starts on are given to session/new's `configOptions`.
    pub options: bool,
    /// A text typed after "!" in Gasho's screen is run by gasho-daemon in the session's folder, shown in the
    /// conversation and sent with the next message (the agent runs no command of the person's).
    pub shell: bool,
    /// Tools, subagents and compactions show as a session of Codex's shows them (codex_acp.rs): the tools named as
    /// codex_map.rs names them and told as hooks (PreToolUse, PostToolUse), a subagent as a call of Agent and work in the
    /// background, a compaction marked.
    pub as_codex: bool,
    /// The field of the rawInput of a permission it asks for that names the MCP server the tool is of (agy's
    /// ServerName, codex-acp's server): a call of a tool of Gasho's MCP server is told by it, and allowed once without
    /// asking the person (gasho_tool_allowed; with codex-acp, only in a session with the orchestration tools). None: the
    /// person is asked about every permission.
    pub mcp_server_in: Option<&'static str>,
}

pub static ANTIGRAVITY: Flavor = Flavor {
    kind: AgentKind::Antigravity,
    name: "Antigravity",
    levels: &LEVELS,
    login: LOGIN,
    prompt_in_meta: true,
    mode: Some("auto"),
    shared: false,
    system_prompt: false,
    always: false,
    load: false,
    options: false,
    shell: false,
    as_codex: false,
    mcp_server_in: Some("ServerName"),
};

pub static QWEN: Flavor = Flavor {
    kind: AgentKind::Qwen,
    name: "Qwen Code",
    levels: &QWEN_LEVELS,
    login: QWEN_LOGIN,
    prompt_in_meta: false,
    mode: None,
    shared: false,
    system_prompt: false,
    always: false,
    load: false,
    options: false,
    shell: false,
    as_codex: false,
    mcp_server_in: None,
};

impl Flavor {
    fn disconnected(&self) -> String {
        format!("{} との接続が切れました。", self.name)
    }

    /// What a session whose turn stopped with gasho-daemon is told once gasho-daemon starts again.
    pub(crate) fn turn_cut(&self) -> String {
        format!(
            "gasho-daemon と {} が止まったため、作業中のターンが中断しました。続けるには、もう一度送ってください。",
            self.name
        )
    }

    fn no_always(&self) -> String {
        format!(
            "{} には「今後も許可」がありません。「許可」か「拒否」で答えてください。",
            self.name
        )
    }

    fn levels(&self) -> Vec<String> {
        self.levels.iter().map(|l| l.to_string()).collect()
    }
}

/// An input to a session: its text, the images it sends (their data), and the files it names (their paths).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyInput {
    /// The request that asked for it (session.input): what session.cancelInput takes. None for one an older version
    /// saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<AgyImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Typed in Gasho's screen: a text after "!" is a command for gasho-daemon to run, for a flavor with `shell`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shell: bool,
    /// 「回答を簡略化」 from this input on (session.input's `simplify`): the session's own takes it when it is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simplify: Option<bool>,
    /// The Gassho mode from this input on (session.input's `gasshoMode`), likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gassho_mode: Option<bool>,
}

/// What an input switches the session to first: one of agy's models (its id), and a thinking level, either one of agy's
/// (`agent_effort`: one the model has) or an effort level of Claude Code's (`effort`: the nearest level the model has).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgySwitch {
    pub model: Option<String>,
    pub agent_effort: Option<String>,
    pub effort: Option<String>,
    /// Its Plan (session.input's `plan`), and whether the orchestration tools answer (`orchestration`).
    pub plan: Option<bool>,
    pub orchestration: Option<bool>,
}

impl AgySwitch {
    /// Whether it switches the model or the thinking level.
    fn of_model(&self) -> bool {
        self.model.is_some() || self.agent_effort.is_some() || self.effort.is_some()
    }
}

/// The mode in which agy and Qwen Code only plan.
const PLAN: &str = "plan";
/// The select in which codex-acp has Codex's Plan, apart from the modes of its permissions (seen of 2.18.0), by its
/// category.
const COLLABORATION: &str = "collaboration_mode";

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyImage {
    pub mime_type: String,
    /// The file it was read from, as the conversation names it.
    pub path: String,
    #[serde(skip)]
    pub data: String,
}

/// Starts the agent (`agy acp`) in a folder, connected to a handler; `true`: as a chat (chat.rs: its agent and hook
/// written into the folder first). With the account of Antigravity the session runs with (AgentAccount.id; the default
/// when None). The text: the rule to start it with, for a flavor that takes it so (empty for none). The last `bool`: its
/// hooks are told to refuse its writes (Subtask::writes_refused).
pub type Start =
    Arc<dyn Fn(&str, bool, Option<&str>, &str, bool, Handler) -> Result<Arc<AcpRpc>, String> + Send + Sync>;

/// What `start` runs, for a relay to run it, from the same arguments (but the handler).
pub type Command = Arc<dyn Fn(&str, bool, Option<&str>, &str, bool) -> Result<AgentCommand, String> + Send + Sync>;

/// The agents in relays (acp_relay.rs), with the setting acp-relay.
pub struct AgyRelay {
    pub relays: Arc<Relays>,
    /// The setting acp-relay: whether an agent started now runs in a relay. Read at each start.
    pub on: Arc<dyn Fn() -> bool + Send + Sync>,
    pub command: Command,
}

/// Told when agy said it is not logged in: with the account (None: the default) of the session it said it for.
pub type LoggedOut = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// Resolves the account id whose HOME a newly spawned process will run with.
pub type ResolveAccount = Arc<dyn Fn(Option<&str>) -> String + Send + Sync>;

/// Runs a command that does nothing in Codex's sandbox: in its sandbox_mode (codex_sandbox::sandbox_mode_of), in the
/// folder of a session, with the account the session runs with (None: the default).
pub type SandboxProbe = Arc<dyn Fn(&'static str, &str, Option<&str>) -> BoxFuture<'static, Probed> + Send + Sync>;

/// What the daemon gives the sessions.
pub struct AgyOptions {
    /// The agent the sessions run.
    pub flavor: &'static Flavor,
    /// Where the sessions are kept.
    pub file: PathBuf,
    /// gasho-daemon's version, told in initialize.
    pub version: String,
    /// The rule a conversation is started with (`_meta.antigravity.systemPrompt.append` of session/new), as it is when
    /// the conversation starts: it depends on the tools of Gasho's MCP server the conversation is given.
    pub instructions: Arc<dyn Fn(Tools) -> String + Send + Sync>,
    /// Gasho's MCP server (`gasho-daemon mcp`), when the program that runs it is known.
    pub mcp: Option<GashoMcp>,
    /// The tools of Gasho's MCP server that a conversation started now is given, with the paragraphs of the rule on them.
    /// A conversation keeps what it was started with: agy is given
    /// the server again when it is opened again (session/load and session/resume forget it), as agy keeps the rule.
    pub mcp_tools: Arc<dyn Fn() -> Tools + Send + Sync>,
    /// The keys of the screen tools (daemon/screen.rs): without them, no session is given the screen tools.
    pub screen_keys: Option<Arc<dyn crate::session_args::ScreenKeys>>,
    /// Starts `agy acp` in a folder, connected to `handler`, as a chat or not.
    pub start: Start,
    /// Whether Gasho's hook is in agy's hooks file and on (agy_hooks::installed).
    pub hook_on: Arc<dyn Fn() -> bool + Send + Sync>,
    pub describe: Arc<dyn Fn(String) -> BoxFuture<'static, Option<Folder>> + Send + Sync>,
    pub changed: Arc<dyn Fn() + Send + Sync>,
    pub event: Arc<dyn Fn(HookEvent) + Send + Sync>,
    pub append: Arc<dyn Fn(String, Vec<TranscriptEntry>) + Send + Sync>,
    /// A turn that the entries just appended began (transcript.turn): (the session, the turn).
    pub turn: Arc<dyn Fn(String, TranscriptTurn) + Send + Sync>,
    /// A turn that ended as agy answered its prompt, with what it said last: (the session, the text), to title the
    /// turn.
    pub turn_ended: Arc<dyn Fn(String, String) + Send + Sync>,
    /// A command that a session's agent began to run (run_command's CommandLine), as written: (the session, the command).
    pub command: crate::codex_sessions::CommandStarted,
    /// agy said it is not logged in: that of the account (None: the default) a session runs with.
    pub logged_out: LoggedOut,
    /// The models agy offers changed (see models).
    pub models_changed: Arc<dyn Fn() + Send + Sync>,
    /// The relays the agents run in, with the setting acp-relay; None: always gasho-daemon's children.
    pub relay: Option<AgyRelay>,
    /// Resolves the account id whose HOME a newly spawned process will actually run with (`None` for flavors without
    /// accounts). Called once per spawn so the account recorded on the session matches the process's environment.
    pub resolve_account: Option<ResolveAccount>,
    /// Probes the sandbox of the sessions (codex_sandbox.rs): Codex's over codex-acp, on Linux.
    pub sandbox_probe: Option<SandboxProbe>,
}

/// The account of Antigravity that a session runs with (`AgySessions::session_account`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionAccount {
    /// A live process started with this resolved account id.
    Running(String),
    /// A live process whose account id was not recorded (e.g. a legacy relay).
    UnknownRunning,
    /// Hibernated (no live process): the next start will resolve `saved.account` (or the default when `None`).
    Hibernated(Option<String>),
}

/// A model of agy's, as Gasho learnt it from configOptions: its id and name, and its thinking levels and default one
/// once a session has run on it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct KnownModel {
    id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_level: Option<String>,
}

impl KnownModel {
    /// The model as Gasho lists it to switch to: the thinking levels of a model no session has run on yet are all of
    /// agy's, and what is asked of it goes to the nearest it has (level_for); one known to have none has none.
    fn agent_model(&self, levels: &[&str]) -> AgentModel {
        let mut efforts = self
            .levels
            .clone()
            .unwrap_or_else(|| levels.iter().map(|l| l.to_string()).collect());
        // Lowest first; a level Gasho does not know after those it does.
        efforts.sort_by_key(|e| levels.iter().position(|l| l == e).unwrap_or(levels.len()));
        AgentModel {
            id: self.id.clone(),
            name: if self.name.is_empty() {
                self.id.clone()
            } else {
                self.name.clone()
            },
            efforts,
            default_effort: self.default_level.clone(),
            fast: None,
        }
    }
}

/// Learns agy's models from configOptions: the list as it gives it, and the thinking levels of its current model (none
/// for a model without thought_level, as agy's Orchestrator models are). `fresh`: the level is the model's default (a
/// conversation just started, or switched from a model without levels: agy 1.5.26 then takes the model's default).
/// Says whether what is known changed.
fn learn(known: &mut Vec<KnownModel>, options: &Value, fresh: bool) -> bool {
    let Some(list) = options.as_array() else { return false };
    let before = known.clone();
    let model = select_of(list, "model");
    if let Some((_, choices)) = &model
        && !choices.is_empty()
    {
        *known = choices
            .iter()
            .map(|(id, name)| {
                let was = before.iter().find(|m| m.id == *id);
                KnownModel {
                    id: id.clone(),
                    name: name.clone(),
                    levels: was.and_then(|m| m.levels.clone()),
                    default_level: was.and_then(|m| m.default_level.clone()),
                }
            })
            .collect();
    }
    if let Some((current, _)) = &model
        && let Some(m) = known.iter_mut().find(|m| m.id == *current)
    {
        match select_of(list, "thought_level") {
            Some((level, levels)) => {
                let levels: Vec<String> = levels
                    .into_iter()
                    .map(|(v, _)| v)
                    .filter(|v| v != DEFAULT_LEVEL)
                    .collect();
                if !levels.is_empty() {
                    m.levels = Some(levels);
                }
                if fresh {
                    m.default_level = (level != DEFAULT_LEVEL).then_some(level);
                }
            }
            None => {
                m.levels = Some(Vec::new());
                m.default_level = None;
            }
        }
    }
    *known != before
}

/// configOptions with a model and no thought_level: the model has no thinking levels.
fn without_levels(config: &[Value]) -> bool {
    select_of(config, "model").is_some() && select_of(config, "thought_level").is_none()
}

/// A select of configOptions by its category: its current value, and its choices (value, name).
fn select_of(config: &[Value], category: &str) -> Option<(String, Vec<(String, String)>)> {
    let o = config.iter().find(|o| str_at(o, "category") == Some(category))?;
    let current = str_at(o, "currentValue")?.to_string();
    let choices = o
        .get("options")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                // A group of options holds its own.
                .flat_map(|c| match c.get("options").and_then(Value::as_array) {
                    Some(inner) => inner.clone(),
                    None => vec![c.clone()],
                })
                .filter_map(|c| {
                    Some((
                        str_at(&c, "value")?.to_string(),
                        str_at(&c, "name").unwrap_or("").to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some((current, choices))
}

/// A request of agy waiting for the person's answer.
#[derive(Clone, Debug)]
struct Pending {
    id: Value,
    info: PermissionRequestInfo,
    ask: Ask,
    /// The tool call it asks for (ask_question), whose result is to say the answer.
    tool: Option<String>,
    /// What a permission asks when it is a question of Qwen Code's (questions_in).
    questions: Option<Vec<AskedQuestion>>,
}

#[derive(Clone, Debug)]
pub(crate) enum Ask {
    /// session/request_permission: the options to allow once, to reject once, and to allow from now on (when offered).
    Permission {
        allow: Option<String>,
        deny: Option<String>,
        always: Option<String>,
    },
    /// elicitation/create: each question's key, the values of its options, and the key of its free answer.
    Question(Vec<(String, Vec<String>, Option<String>)>),
}

/// A session as antigravity-sessions.json keeps it.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    session_id: String,
    cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_name: bool,
    launched_at: i64,
    #[serde(default)]
    last_activity_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    launched_by: Option<SessionParent>,
    /// The thinking level Gasho chose, set again after agy forgets it (session/resume and session/load).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    level: Option<String>,
    /// The model agy last said the session runs on (its id), set again after agy forgets it as the level is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// The profile it was started with (chat.rs), as saved: agy is started as a chat each time it starts again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// 「回答を簡略化」 is on (g2/simplify.rs): told with each message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    simplify: bool,
    /// It is in the Gassho mode (gassho_mode.rs): told with each message, and a fork is in it too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    gassho_mode: bool,
    #[serde(default)]
    entries: Vec<TranscriptEntry>,
    /// The G2RUSL texts it passed through g2_check (g2.rs): what `entries` keeps of a call is cut.
    #[serde(default, skip_serializing_if = "Cards::is_empty")]
    cards: Cards,
    /// Inputs not sent yet.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    queue: VecDeque<AgyInput>,
    /// The tools of Gasho's MCP server it was started with (AgyOptions::mcp_tools): `visuals` and `steps`.
    #[serde(flatten)]
    tools: Tools,
    /// How the person has switched its orchestration tools, while it has them (`tools`).
    #[serde(default, skip_serializing_if = "Switched::is_default")]
    switched: Switched,
    /// It was started without them (Flavor::prompt_in_meta): agy, which keeps the rule of a conversation's start, is
    /// given theirs each time it opens the conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    orchestration_late: bool,
    /// It is in Plan, and the mode it was in before: agy opens it again in neither.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_plan: Option<String>,
    /// A session of Codex: the mode the person chose for its permissions (set_permissions), or put it in elsewhere since
    /// (note_choice), set again when it is opened again and in its forks, whether it is in Plan or not. It goes before
    /// `before_plan`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    chosen_mode: Option<String>,
    /// `chosen_mode` is to be set before anything is sent: it narrows it and codex-acp did not take it, or it was chosen
    /// in Plan, which the session left by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mode_unsettled: bool,
    /// A session of Codex: the mode it was last in, and those it was offered, which are told while it is hibernated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mode_options: Vec<ModeOption>,
    /// It is a subtask that another session gave: what it is kept to, its mode for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subtask: Option<Subtask>,
    /// The hooks of its agy were told to refuse its writes (Subtask::writes_refused): not where a gasho-daemon from
    /// before #610 started it, in a relay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    writes_refused: bool,
    /// The account of Antigravity it runs with (4rtofl/Gasho.Daemon#231), while accounts of Antigravity are managed:
    /// that of its start, kept while it hibernates and wakes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// The relay its agent runs in (acp_relay.rs), while it runs there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<RelayKept>,
    /// A turn was under way (Session::turn): a gasho-daemon that starts again tells it was cut, unless a relay goes on
    /// with it (tell_cut).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    turn: bool,
    /// The commands run after "!" since the last message, with what they printed: sent before the next one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shell_said: Vec<String>,
    /// The entries of the conversation no longer kept (the oldest, past MAX_ENTRIES), and the person's messages among
    /// them (said_by_person): what the agent gives again is laid after what Gasho kept by them (merge_replayed), and
    /// its older pages are read from the agent (read_page).
    #[serde(default, skip_serializing_if = "is_zero")]
    dropped: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    dropped_said: usize,
    /// The session cursor at the end of its last turn that ended (codex-acp's `after:<turn>`, session-cursors.md), and
    /// how many entries the conversation had then (counting those dropped): a fork is made there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    end_at: Option<usize>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// An entry of a conversation, made now.
fn entry_now(role: TranscriptEntryRole, blocks: Vec<TranscriptBlock>, interrupted: bool) -> TranscriptEntry {
    TranscriptEntry {
        blocks,
        compaction: None,
        interrupted: interrupted.then_some(true),
        is_sidechain: None,
        queued: None,
        role,
        stop_blocked: None,
        ts: Some(iso_time(now_ms())),
        uuid: random_uuid(),
    }
}

/// A session's relay, and what the session knows of what agy said that a gasho-daemon attaching to the relay again
/// needs: agy does not say it again.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayKept {
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    config: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<SkillInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<ContextWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_said: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    asking: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    answers: HashMap<String, String>,
    /// The last of the entries was still being written, and which message it was (its messageId, if it had one): it is
    /// gone on with. A gasho-daemon that does not know this (up to 1.132) has the entry as it is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    writing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// The resolved account id whose HOME the relay's process was started with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}

impl RelayKept {
    fn named(name: Option<String>, account: Option<String>) -> Option<RelayKept> {
        name.map(|name| RelayKept {
            name,
            account,
            ..RelayKept::default()
        })
    }
}

type Opening = Shared<BoxFuture<'static, Result<(), String>>>;

/// What agy says of a session before it is known here (session/new is answered before the session is added).
#[derive(Default)]
struct Early {
    rpc: Option<Arc<AcpRpc>>,
    heard: Vec<Incoming>,
}

struct Session {
    serial: u64,
    saved: Saved,
    info: SessionInfo,
    rpc: Option<Arc<AcpRpc>>,
    /// The resolved account id whose HOME the live `rpc` process was started with (`None` while hibernated or when
    /// attached to a legacy relay without a recorded account).
    running_account: Option<String>,
    opening: Option<Opening>,
    /// The text being written, not recorded yet: (role, text), and the message it is of (messageId), when told.
    chunk: Option<(TranscriptEntryRole, String)>,
    chunk_id: Option<String>,
    /// The entries Gasho let go of (Saved::dropped), as the agent gave them again (read_page): until then, None.
    older: Option<Vec<TranscriptEntry>>,
    /// The order in which what is appended is sent (`appended`).
    order: Order,
    /// A session/load gave the end of the session (its end cursor): it is where the conversation ends once merged.
    end_replayed: bool,
    /// Only a conversation being read (entries_of), not a session: what it says is told to no one.
    reading: bool,
    /// While session/load gives the conversation again: what it gave, merged with what Gasho kept once it is answered
    /// (merge_replayed).
    replay: Option<Vec<TranscriptEntry>>,
    /// The prompts sent, and the last one: the turn goes on until it is answered (an earlier one is answered at once
    /// when another is sent while it runs).
    prompts: u64,
    turn: Option<u64>,
    /// What the turn said last, for its Stop.
    last_said: Option<String>,
    /// The usage limit that the last turn stopped at, as codex-acp and Qwen Code say with an error.
    spent: Option<Hit>,
    pending: indexmap::IndexMap<String, Pending>,
    /// ask_question's calls not ended yet, and the answers given to them: agy ends the call with nothing in its
    /// result, so the result recorded says the question and its answer (as Claude Code's AskUserQuestion does).
    asking: Vec<String>,
    answers: HashMap<String, String>,
    /// The tools already recorded as used, and those whose result is recorded.
    tools: HashSet<String>,
    results: HashSet<String>,
    /// configOptions as agy last told them.
    config: Vec<Value>,
    commands: Vec<SkillInfo>,
    hibernated: bool,
    resume_error: Option<String>,
    /// Sending what waits in `queue` (one at a time).
    sending: bool,
    /// Inputs switching the thinking level first: what waits is not sent until they have.
    holding: usize,
    /// Held while its permissions are changed, while it is opened again, while it is copied, and while an input is sent:
    /// nothing is sent with permissions that are being changed, nor with those that the person narrowed in vain, and no
    /// copy is made with any but those it has. Never taken before the session is waited for to open (ensure), which
    /// takes it.
    permitting: Arc<tokio::sync::Mutex<()>>,
    /// The subagents it started (as_codex), by their sessions' ids, in the order they started.
    children: indexmap::IndexMap<String, Child>,
    /// The command after "!" running (its process group), if any.
    shell: Option<u32>,
    /// The tools whose start was told as a hook (as_codex): their names and what they are about, for their end.
    told: HashMap<String, (String, String)>,
    /// What was told of the tool calls not ended yet (as_codex), for the cards of the permissions asked about them:
    /// by the subagent's session ("" for the session's own) and the call's id (codex_acp::keep_call).
    calls: indexmap::IndexMap<(String, String), Value>,
    /// Codex's web searches under way (as_codex): what was told of each so far. One shows once it has ended, with what
    /// it searched for, as the app-server's session shows one.
    searching: HashMap<String, Value>,
    /// Why its sandbox could not start, as its last probe told, and the number of that probe, so that what an older one
    /// tells is left out (schedule_sandbox_probe). Neither is saved.
    sandbox_problem: Option<SandboxProblem>,
    sandbox_check_gen: u64,
}

/// A subagent of a session (codex-acp's subagent_update): a session of its own, whose updates come over the parent's
/// process. It shows in the parent's conversation as a call of Agent, its result what it said last.
#[derive(Debug, Default)]
struct Child {
    title: Option<String>,
    /// What it was asked (the parent's first message to it).
    prompt: Option<String>,
    /// What it said since it last started working.
    said: String,
    /// Its call of Agent is recorded; its result is.
    called: bool,
    running: bool,
    started_at: Option<i64>,
    /// Its tools whose start was told, and those whose end was.
    told: HashMap<String, (String, String)>,
    ended: HashSet<String>,
    /// Its result is recorded (once, as it first stops working).
    resulted: bool,
}

/// A shared process of the agent (Flavor::shared): its connection and what initialize said it can do.
struct Proc {
    rpc: Arc<AcpRpc>,
    caps: Value,
    /// The relay it runs in (acp_relay.rs), with the setting acp-relay.
    relay: Option<String>,
    /// Starts (and model readings) under way on it, with no session using it yet.
    starting: usize,
}

impl Session {
    fn new(serial: u64, saved: Saved, kind: AgentKind) -> Session {
        let info: SessionInfo = serde_json::from_value(json!({
            "sessionId": saved.session_id, "agent": kind, "cwd": saved.cwd, "status": "idle", "rcMode": "none",
            "prLinks": [], "managed": true, "startedAt": saved.launched_at,
            "lastActivityAt": saved.last_activity_at.max(saved.launched_at),
        }))
        .expect("a session of an agent over ACP");
        let mut s = Session {
            serial,
            saved,
            info,
            rpc: None,
            running_account: None,
            opening: None,
            chunk: None,
            chunk_id: None,
            older: None,
            order: Order::default(),
            end_replayed: false,
            reading: false,
            replay: None,
            prompts: 0,
            turn: None,
            last_said: None,
            spent: None,
            pending: Default::default(),
            asking: Vec::new(),
            answers: HashMap::new(),
            tools: HashSet::new(),
            results: HashSet::new(),
            config: Vec::new(),
            commands: Vec::new(),
            hibernated: true,
            resume_error: None,
            sending: false,
            holding: 0,
            permitting: Arc::default(),
            children: Default::default(),
            shell: None,
            told: HashMap::new(),
            calls: Default::default(),
            searching: HashMap::new(),
            sandbox_problem: None,
            sandbox_check_gen: 0,
        };
        s.info.name = s.saved.name.clone();
        s.info.title = s.saved.title.clone().or_else(|| s.saved.name.clone());
        s.info.launched_by = s.saved.launched_by.clone();
        s.info.account = s.saved.account.clone();
        s.info.profile = crate::chat::profile_of(s.saved.profile.as_deref());
        // Until agy says its configOptions (when the session starts again), the model and level kept stand for them.
        s.info.simplify = s.saved.simplify.then_some(true);
        s.info.plan = s.saved.plan.then_some(true);
        s.info.model = s.saved.model.clone();
        s.info.agent_effort = s.saved.level.clone();
        s.info.effort = s.saved.level.as_deref().and_then(|l| l.parse::<EffortLevel>().ok());
        s.tools = s.saved.entries.iter().flat_map(tool_ids).collect();
        s
    }

    /// agy runs and goes on with the conversation: not while it starts again (session/resume or session/load not
    /// answered yet), when what is sent would come before the conversation.
    fn connected(&self) -> bool {
        !self.hibernated && self.opening.is_none() && self.rpc.as_ref().is_some_and(|r| r.open())
    }

    /// Whether its orchestration tools answer; None without them.
    fn orchestration(&self) -> Option<bool> {
        self.saved.tools.orchestration.then_some(!self.saved.switched.off)
    }

    /// What is kept of it: with what a gasho-daemon attaching to its relay again needs, and, as this one ends
    /// (`exiting`), what is being written.
    fn saved_now(&self, exiting: bool) -> Saved {
        let mut saved = self.saved.clone();
        saved.turn |= self.turn.is_some();
        if let Some(r) = saved.relay.as_mut() {
            r.config.clone_from(&self.config);
            r.commands.clone_from(&self.commands);
            r.context.clone_from(&self.info.context);
            r.last_said.clone_from(&self.last_said);
            r.asking.clone_from(&self.asking);
            r.answers.clone_from(&self.answers);
            r.account.clone_from(&self.running_account);
            if let Some((role, text)) = self.chunk.clone().filter(|_| exiting && self.replay.is_none()) {
                if role == TranscriptEntryRole::Assistant {
                    r.last_said = Some(text.clone());
                }
                r.writing = true;
                r.message.clone_from(&self.chunk_id);
                let blocks = vec![TranscriptBlock::Text { text, cards: None }];
                saved.entries.push(entry_now(role, blocks, false));
            }
        }
        saved
    }

    /// Takes what was kept of what agy said, attached to its relay again.
    fn take_kept(&mut self) {
        let Some(r) = self.saved.relay.take() else { return };
        if !r.config.is_empty() {
            self.apply_config(&Value::Array(r.config), false);
        }
        self.commands = r.commands;
        if r.context.is_some() {
            self.info.context = r.context;
        }
        self.last_said = r.last_said;
        self.asking = r.asking;
        self.answers = r.answers;
        if r.writing
            && let Some(e) = self.saved.entries.pop()
        {
            let text = e.blocks.into_iter().filter_map(|b| match b {
                TranscriptBlock::Text { text, .. } => Some(text),
                _ => None,
            });
            self.chunk = Some((e.role, text.collect()));
            self.chunk_id = r.message;
        }
        self.running_account = r.account;
        self.saved.relay = RelayKept::named(Some(r.name), self.running_account.clone());
    }

    fn rpc_is(&self, rpc: &Arc<AcpRpc>) -> bool {
        self.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc))
    }

    fn status(&mut self) {
        self.info.status = if !self.pending.is_empty() {
            SessionStatus::Waiting
        } else if self.turn.is_some() || self.shell.is_some() {
            SessionStatus::Busy
        } else {
            SessionStatus::Idle
        };
        self.info.waiting_for = (!self.pending.is_empty()).then(|| "permission prompt".to_string());
    }

    fn touch(&mut self) {
        let now = now_ms();
        self.saved.last_activity_at = now;
        self.info.last_activity_at = Some(Int(now));
    }

    /// Records an entry; returns it when the browsers are to be told of it.
    fn record(
        &mut self,
        role: TranscriptEntryRole,
        blocks: Vec<TranscriptBlock>,
        interrupted: bool,
    ) -> Option<TranscriptEntry> {
        self.put(entry_now(role, blocks, interrupted))
    }

    /// Records the error that a turn ended with, as record does.
    fn record_error(&mut self, text: String) -> Option<TranscriptEntry> {
        let mut entry = entry_now(
            TranscriptEntryRole::System,
            vec![TranscriptBlock::Text { text, cards: None }],
            false,
        );
        entry.uuid += TURN_ERROR;
        self.put(entry)
    }

    fn put(&mut self, entry: TranscriptEntry) -> Option<TranscriptEntry> {
        if let Some(replayed) = self.replay.as_mut() {
            replayed.push(entry);
            return None;
        }
        self.keep(entry.clone());
        Some(entry)
    }

    /// Keeps an entry of the conversation: the latest MAX_ENTRIES are kept, from a message of the person's on (whole
    /// turns go), so that what was let go of is counted by the person's messages (Saved::dropped_said).
    fn keep(&mut self, entry: TranscriptEntry) {
        self.saved.entries.push(entry);
        let over = self.saved.entries.len().saturating_sub(MAX_ENTRIES);
        if over == 0 {
            return;
        }
        let cut = self
            .saved
            .entries
            .iter()
            .enumerate()
            .skip(over)
            .find(|(_, e)| said_by_person(e))
            .map_or(over, |(i, _)| i);
        let gone: Vec<TranscriptEntry> = self.saved.entries.drain(..cut).collect();
        self.saved.dropped += gone.len();
        self.saved.dropped_said += gone.iter().filter(|e| said_by_person(e)).count();
        if let Some(older) = self.older.as_mut() {
            older.extend(gone);
        }
    }

    /// The whole conversation as the pages count it: what was let go of and read again (older), then what is kept.
    fn whole(&self) -> std::borrow::Cow<'_, [TranscriptEntry]> {
        match &self.older {
            Some(o) if !o.is_empty() => std::borrow::Cow::Owned(o.iter().chain(&self.saved.entries).cloned().collect()),
            _ => std::borrow::Cow::Borrowed(&self.saved.entries[..]),
        }
    }

    /// Records the text being written.
    fn flush(&mut self) -> Option<TranscriptEntry> {
        self.chunk_id = None;
        let (role, mut text) = self.chunk.take()?;
        if role == TranscriptEntryRole::User
            && let Cow::Owned(said) = without_note(&text)
        {
            // What was told with a message may be a message of its own in the agent's record.
            if said.is_empty() {
                return None;
            }
            text = said;
        }
        if role == TranscriptEntryRole::Assistant {
            self.last_said = Some(text.clone());
        }
        self.record(role, vec![TranscriptBlock::Text { cards: None, text }], false)
    }

    /// Takes configOptions: the model (its id), and the thinking level, also as Gasho's effort level. `remember`: the
    /// model is kept as the session's, to be set again; not what agy goes back to on session/resume and session/load.
    fn apply_config(&mut self, options: &Value, remember: bool) {
        let Some(list) = options.as_array() else { return };
        let mode = self.mode();
        self.config = list.clone();
        self.note_modes(mode);
        self.info.model = self.select("model").map(|(current, _)| current);
        if remember {
            self.saved.model.clone_from(&self.info.model);
        }
        let level = self
            .select("thought_level")
            .map(|(current, _)| current)
            .filter(|l| l != DEFAULT_LEVEL);
        self.info.effort = level.as_deref().and_then(|l| l.parse::<EffortLevel>().ok());
        self.info.agent_effort = level;
    }

    /// The mode the agent has it in.
    fn mode(&self) -> Option<String> {
        self.select("mode").map(|(current, _)| current)
    }

    /// The sandbox_mode of Codex to probe: none of a chat, of a hibernated session, nor in a mode without a sandbox.
    fn sandbox_to_probe(&self) -> Option<&'static str> {
        if self.saved.profile.is_some() || self.hibernated {
            return None;
        }
        codex_sandbox::sandbox_mode_of(self.mode().as_deref())
    }

    /// Leaves out what the probe under way will tell, and what the last one told; whether that was a problem.
    fn forget_sandbox_check(&mut self) -> bool {
        self.sandbox_check_gen += 1;
        self.sandbox_problem.take().is_some()
    }

    /// Takes the mode that its configOptions say it is in now, after `before`.
    fn note_modes(&mut self, before: Option<String>) {
        // Forgotten as it leaves Plan.
        let before_plan = self.saved.before_plan.clone();
        self.note_mode(before.clone());
        self.note_permission();
        self.note_choice(before.as_deref(), before_plan.as_deref());
    }

    /// Takes whether it is in Plan now, and what it was in `before`, to go back to. Not while the conversation is
    /// opened again: agy opens it in its default mode, and it is put in Plan again then.
    fn note_mode(&mut self, before: Option<String>) {
        if self.opening.is_some() {
            return;
        }
        // A Plan of its own leaves the mode as it is: there is none to go back to.
        let apart = self.plan_category() == COLLABORATION;
        let Some((mode, _)) = self.select(self.plan_category()) else {
            return;
        };
        let plan = mode == PLAN;
        if !plan || apart {
            self.saved.before_plan = None;
        } else if !self.saved.plan {
            self.saved.before_plan = before;
        }
        self.saved.plan = plan;
        self.info.plan = plan.then_some(true);
    }

    /// A select of configOptions by its category: its current value, and its choices (value, name).
    fn select(&self, category: &str) -> Option<(String, Vec<(String, String)>)> {
        select_of(&self.config, category)
    }

    /// The select that has its Plan: one of its own, or its mode.
    fn plan_category(&self) -> &'static str {
        if self.select(COLLABORATION).is_some() {
            COLLABORATION
        } else {
            "mode"
        }
    }

    /// Has its configOptions say that it is in `mode`.
    fn set_mode_told(&mut self, mode: &str) {
        if let Some(o) = self.config.iter_mut().find(|o| str_at(o, "category") == Some("mode")) {
            o["currentValue"] = json!(mode);
        }
    }

    /// It was put in `mode`, which the person chose for its permissions.
    fn permitted(&mut self, mode: &str) {
        self.saved.chosen_mode = Some(mode.into());
        self.saved.mode_unsettled = false;
        // It may have been put in another since.
        self.note_choice(None, None);
    }

    /// Takes what a session of Codex may do without asking (its mode, but for Plan), and what it is offered.
    fn note_permission(&mut self) {
        if self.info.agent != Some(AgentKind::Codex) {
            return;
        }
        let Some((mode, offered)) = self.select("mode") else {
            return;
        };
        let offered = offered.into_iter().filter(|(id, _)| id != PLAN);
        self.saved.mode_options = offered.map(|(id, name)| ModeOption { id, name }).collect();
        if mode != PLAN {
            self.saved.last_mode = Some(mode);
        }
    }

    /// Compares the mode it is in with the one chosen for its permissions, where there is one. Put in another elsewhere
    /// (by another client of Codex's), it is not put back in the one chosen here, which may go further: the other is the
    /// one chosen then. One that is known to go further is not taken: it is put back from that as it is opened again. Of
    /// a change made here it is told too, which is the same. `before`: the mode it was in when it was last told of one,
    /// if that is known, and `before_plan` the one it was in before that when that was Plan.
    fn note_choice(&mut self, before: Option<&str>, before_plan: Option<&str>) {
        // What it is in as it is opened again, no one chose: it is put in the one chosen then (open).
        if self.opening.is_some() || !self.runs() {
            return;
        }
        let (Some(mode), Some(chosen)) = (self.mode(), self.saved.chosen_mode.as_deref()) else {
            return;
        };
        if mode == PLAN {
            return;
        }
        let wider = widens(chosen, &mode);
        let planned = before == Some(PLAN);
        // It left Plan by itself, for the mode it had before: what the person chose since is still to be set. When that
        // is not known, another client may have put it in this one.
        let back = planned && before_plan.is_some_and(|b| b == mode);
        // Told of again, it was not put in it since: what is still to be set stays so.
        let again = before.is_some_and(|b| b == mode);
        if mode != chosen && (back || (planned && wider)) {
            self.saved.mode_unsettled = true;
        } else if mode == chosen || !(wider || again) {
            self.saved.chosen_mode = Some(mode);
            self.saved.mode_unsettled = false;
        }
    }

    /// The mode chosen for its permissions, and whether it is to be set before anything is sent.
    fn choice(&self) -> (Option<String>, bool) {
        (self.saved.chosen_mode.clone(), self.saved.mode_unsettled)
    }

    /// Whether the agent has the session: it is open, though what opened it may not have said so yet (`opening`).
    fn runs(&self) -> bool {
        !self.hibernated && self.rpc.as_ref().is_some_and(|r| r.open())
    }

    /// The mode of its permissions: the one it goes back to while its mode is Plan, and the one it is given again while
    /// it does not run.
    fn permission_mode(&self) -> Option<String> {
        let saved = &self.saved;
        let told = self.mode().filter(|m| self.runs() && m != PLAN);
        told.or_else(|| {
            let plans = self.runs().then(|| saved.before_plan.clone()).flatten();
            saved.chosen_mode.clone().or(plans).or_else(|| saved.last_mode.clone())
        })
    }

    /// Why the person may not change its permissions: a chat has those of a chat, and what another session gave has
    /// those it was given (Subtask).
    fn unchangeable(&self) -> Option<&'static str> {
        if self.info.agent != Some(AgentKind::Codex) {
            Some(NOT_CODEX)
        } else if self.saved.profile.is_some() {
            Some(OF_CHAT)
        } else if self.saved.subtask.is_some() {
            Some(OF_SUBTASK)
        } else {
            None
        }
    }

    /// SessionInfo.permissions, of a session of Codex whose mode is known.
    fn permissions(&self) -> Option<SessionPermissions> {
        if self.info.agent != Some(AgentKind::Codex) {
            return None;
        }
        let mode = self.permission_mode()?;
        let changeable = self.unchangeable().is_none();
        Some(permissions_of(Some(&mode), &self.saved.mode_options, changeable))
    }

    /// Records the compaction of the conversation, as a session of Codex marks it.
    fn mark_compacted(&mut self) -> Vec<TranscriptEntry> {
        let mut out: Vec<TranscriptEntry> = self.flush().into_iter().collect();
        if let Some(mut e) = self.record(
            TranscriptEntryRole::System,
            vec![TranscriptBlock::Text {
                cards: None,
                text: "Conversation compacted".into(),
            }],
            false,
        ) {
            e.compaction = Some(TranscriptEntryCompaction::Mark);
            if let Some(kept) = self.saved.entries.last_mut().filter(|k| k.uuid == e.uuid) {
                kept.compaction = e.compaction;
            }
            out.push(e);
        }
        out
    }

    /// Keeps what an update tells of a tool call until the call ends; `from` is the subagent it is of ("" for none).
    fn keep_call(&mut self, from: &str, update: &Value) {
        let Some(tool) = str_at(update, "toolCallId") else {
            return;
        };
        let key = (from.to_string(), tool.to_string());
        if matches!(str_at(update, "status"), Some("completed" | "failed")) {
            self.calls.shift_remove(&key);
            return;
        }
        let kept = crate::codex_acp::keep_call(self.calls.get(&key).cloned(), update);
        self.calls.insert(key, kept);
        if self.calls.len() > MAX_CALLS {
            self.calls.shift_remove_index(0);
        }
    }

    /// Records the call of Agent that started the subagent `child` (once), with what it was asked; and its start told.
    fn call_child(&mut self, child: &str) -> (Vec<TranscriptEntry>, Option<HookEvent>) {
        let Some(c) = self.children.get_mut(child).filter(|c| !c.called) else {
            return (Vec::new(), None);
        };
        c.called = true;
        let prompt = c.prompt.clone().or_else(|| c.title.clone()).unwrap_or_default();
        let summary = c
            .title
            .clone()
            .unwrap_or_else(|| crate::turns::head(&prompt, MAX_SUMMARY));
        let block = TranscriptBlock::ToolUse {
            id: Some(child.into()),
            input: clip(&stringify_pretty(&json!({ "prompt": prompt })), MAX_TOOL),
            name: "Agent".into(),
            sent: None,
            summary: (!summary.is_empty()).then(|| clip(&summary, MAX_SUMMARY)),
        };
        let mut out: Vec<TranscriptEntry> = self.flush().into_iter().collect();
        out.extend(self.record(TranscriptEntryRole::Assistant, vec![block], false));
        let event = tool_event(&self.info.session_id, &self.info.cwd, "PreToolUse", "Agent", &summary);
        (out, Some(event))
    }

    /// The subagent `child` stopped working: its result (what it said) is recorded the first time, after its call.
    fn end_child(&mut self, child: &str, failed: bool) -> (Vec<TranscriptEntry>, Vec<HookEvent>) {
        let (mut out, mut events) = (Vec::new(), Vec::new());
        let Some(c) = self.children.get_mut(child) else {
            return (out, events);
        };
        c.running = false;
        if c.resulted {
            return (out, events);
        }
        c.resulted = true;
        let said = std::mem::take(&mut c.said);
        let summary = c.title.clone().unwrap_or_default();
        let (called, event) = self.call_child(child);
        out.extend(called);
        events.extend(event);
        let content = if crate::js::trim(&said).is_empty() {
            "サブエージェントが終わりました。".to_string()
        } else {
            clip(crate::js::trim(&said), MAX_TOOL)
        };
        out.extend(self.flush());
        out.extend(self.record(
            TranscriptEntryRole::User,
            vec![TranscriptBlock::ToolResult {
                content,
                is_error: failed,
                tool_use_id: Some(child.into()),
            }],
            false,
        ));
        let end = if failed { "PostToolUseFailure" } else { "PostToolUse" };
        events.push(tool_event(
            &self.info.session_id,
            &self.info.cwd,
            end,
            "Agent",
            &summary,
        ));
        (out, events)
    }

    /// Its subagents at work, as its work in the background.
    fn background(&mut self) {
        let running: Vec<BackgroundTask> = self
            .children
            .iter()
            .filter(|(_, c)| c.running)
            .map(|(id, c)| BackgroundTask {
                command: None,
                id: id.clone(),
                kind: BackgroundTaskKind::Agent,
                started_at: c.started_at.map(Int),
                title: c
                    .prompt
                    .as_deref()
                    .and_then(|p| p.lines().map(str::trim).find(|l| !l.is_empty()))
                    .map(|l| clip(l, MAX_SUMMARY))
                    .or_else(|| c.title.clone())
                    .unwrap_or_else(|| "サブエージェント".into()),
            })
            .collect();
        self.info.background = (!running.is_empty()).then_some(running);
    }

    fn config_id(&self, category: &str) -> Option<String> {
        self.config
            .iter()
            .find(|o| str_at(o, "category") == Some(category))
            .and_then(|o| str_at(o, "id"))
            .map(String::from)
    }
}

#[derive(Default)]
struct Inner {
    sessions: indexmap::IndexMap<String, Session>,
    serial: u64,
    early: Vec<Early>,
    /// The past conversations as agy last listed them for a folder (agy started there), and when.
    listed: std::collections::HashMap<String, (i64, Vec<Value>)>,
    /// agy's models as its sessions told them (antigravity-models.json): none until one has run.
    models: Vec<KnownModel>,
    /// The shared processes (Flavor::shared), by the account they run with (None: the default) and whether they run
    /// chats: a chat of Codex runs in a process of its own, started with the config of a chat (chat::codex_acp_chat_env).
    procs: HashMap<(Option<String>, bool), Proc>,
    /// The plan's usage limits of each account as codex-acp last told them (quota/status, quota/status_update;
    /// as_codex), shown in the account's sessions, and the plan its auth/status names.
    limits: HashMap<Option<String>, CodexLimits>,
    plans: HashMap<Option<String>, String>,
    /// The conversations being read (entries_of), by their serials: what the agent gave of them goes there.
    reads: HashMap<u64, Session>,
}

impl Inner {
    /// Stops keeping what a starting process of agy says; returns what it said.
    fn forget_early(&mut self, rpc: &Arc<AcpRpc>) -> Vec<Incoming> {
        match self
            .early
            .iter()
            .position(|e| e.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc)))
        {
            Some(i) => self.early.remove(i).heard,
            None => Vec::new(),
        }
    }

    fn session(&mut self, id: &str, serial: u64) -> Option<&mut Session> {
        self.sessions.get_mut(id).filter(|s| s.serial == serial)
    }

    /// Takes what a shared process said of the session `id` before it was known here; what it said of others stays.
    fn take_early(&mut self, rpc: &Arc<AcpRpc>, id: &str) -> Vec<Incoming> {
        let Some(e) = self
            .early
            .iter_mut()
            .find(|e| e.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc)))
        else {
            return Vec::new();
        };
        let (mine, rest): (Vec<Incoming>, Vec<Incoming>) = e.heard.drain(..).partition(|m| session_of(m) == Some(id));
        e.heard = rest;
        mine
    }
}

/// What is kept of a shared process's messages about sessions not known (yet): the latest.
const MAX_EARLY: usize = 500;

/// The session a message of the agent is about.
fn session_of(m: &Incoming) -> Option<&str> {
    match m {
        Incoming::Notification { params, .. } | Incoming::Request { params, .. } => {
            params.get("sessionId").and_then(Value::as_str)
        }
        Incoming::Closed => None,
    }
}

/// A start (or reading of models) under way on a shared process: while it lasts, the process is not ended for want of
/// a session; once it is over, the process ends if no session uses it.
struct Starting<'a> {
    sessions: &'a AgySessions,
    rpc: Arc<AcpRpc>,
}

impl Starting<'_> {
    fn rpc(&self) -> Arc<AcpRpc> {
        self.rpc.clone()
    }
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        {
            let mut inner = self.sessions.lock();
            if let Some(p) = inner.procs.values_mut().find(|p| Arc::ptr_eq(&p.rpc, &self.rpc)) {
                p.starting = p.starting.saturating_sub(1);
            }
        }
        self.sessions.release(&self.rpc);
    }
}

/// ACP's systemPrompt of session/new and session/load: the rule, appended to the agent's own.
fn system_prompt(rule: &str) -> Value {
    json!({ "mode": "append", "content": [{ "type": "text", "text": rule }] })
}

pub struct AgySessions {
    o: AgyOptions,
    inner: Mutex<Inner>,
    saving: tokio::sync::Mutex<()>,
    /// One shared process starts at a time.
    spawning: tokio::sync::Mutex<()>,
    me: Weak<AgySessions>,
    /// gasho-daemon is ending (detach_all): a connection that ends ends nothing of its session.
    exiting: std::sync::atomic::AtomicBool,
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn tool_ids(e: &TranscriptEntry) -> Vec<String> {
    e.blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::ToolUse { id, .. } => id.clone(),
            _ => None,
        })
        .collect()
}

/// What of a conversation the agent gave again (session/load's replay) goes after what Gasho kept of it: all of it
/// when Gasho kept nothing (a past conversation opened again); else the turns after Gasho's record, those that went on
/// elsewhere (over Codex's app-server, or in the agent's own client: 4rtofl/Gasho.Daemon#347). They are told apart by
/// the person's messages (said_by_person): Gasho's record has `kept` of them and `dropped` it let go of, and the replay
/// is taken from the one after them. Gasho's record is fuller than the replay (its images, the commands after "!", the
/// calls of subagents), and the screen cannot be told to take back entries it was sent: the replay is never laid over
/// it.
pub(crate) fn merge_replayed(
    kept: &[TranscriptEntry],
    dropped: usize,
    replayed: Vec<TranscriptEntry>,
) -> Vec<TranscriptEntry> {
    if kept.is_empty() && dropped == 0 {
        return replayed;
    }
    let had = dropped + kept.iter().filter(|e| said_by_person(e)).count();
    let mut seen = 0;
    let after = replayed.iter().position(|e| {
        if said_by_person(e) {
            seen += 1;
        }
        seen > had
    });
    match after {
        Some(i) => replayed.into_iter().skip(i).collect(),
        None => Vec::new(),
    }
}

/// The last turn Gasho has of a conversation (that of its last message of the person's), as the agent gives it when
/// read again: what follows that message in the replay (said_by_person counts them as merge_replayed does).
pub(crate) fn last_turn_again(
    kept: &[TranscriptEntry],
    dropped: usize,
    replayed: Vec<TranscriptEntry>,
) -> Vec<TranscriptEntry> {
    let had = dropped + kept.iter().filter(|e| said_by_person(e)).count();
    if had == 0 {
        return replayed;
    }
    let mut seen = 0;
    let Some(i) = replayed.iter().position(|e| {
        if said_by_person(e) {
            seen += 1;
        }
        seen == had
    }) else {
        return Vec::new();
    };
    replayed.into_iter().skip(i + 1).collect()
}

/// A message of the person's in a conversation: what was sent to the agent, as Gasho records it and as the agent gives
/// it again. Not a tool's result, a compaction, nor a command run after "!" (Gasho's own entries: the agent has it
/// with the next message).
pub(crate) fn said_by_person(e: &TranscriptEntry) -> bool {
    if e.role != TranscriptEntryRole::User || e.compaction.is_some() {
        return false;
    }
    let Some(TranscriptBlock::Text { text, .. }) = e.blocks.first() else {
        return false;
    };
    if e.blocks.iter().any(|b| matches!(b, TranscriptBlock::ToolResult { .. })) {
        return false;
    }
    !(text.starts_with("<bash-stdout>") || (text.starts_with("<bash-input>") && text.ends_with("</bash-input>")))
}

/// The thinking level of the agent (its `levels`) for an effort level: the same, or the highest it has below it
/// ("max" asks for its highest). Turning thinking off is never the nearest: only asked for by its name.
pub fn level_for(levels: &[&str], effort: &str, choices: &[String]) -> Option<String> {
    if effort == NO_THINKING {
        let off = levels.contains(&NO_THINKING) && choices.iter().any(|c| c == NO_THINKING);
        return off.then(|| NO_THINKING.to_string());
    }
    let wanted = if effort == "max" {
        levels.len() - 1
    } else {
        levels.iter().position(|l| *l == effort)?
    };
    let has = |l: &&&str| **l != NO_THINKING && choices.iter().any(|c| c == **l);
    // The nearest below (or the same), else the lowest it has.
    levels[..=wanted]
        .iter()
        .rev()
        .find(has)
        .or_else(|| levels.iter().find(has))
        .map(|l| l.to_string())
}

/// Why an input cannot switch session `s` as `switch` asks: a model agy does not offer (as the session's configOptions
/// list them, else as Gasho learnt them), or a level of agy's that the model does not have (any, for a model without
/// thinking levels). A model whose levels are not known yet takes any of agy's, set as the nearest it has.
fn switch_problem(flavor: &Flavor, s: &Session, known: &[KnownModel], switch: &AgySwitch) -> Option<String> {
    if switch.model.is_none() && switch.agent_effort.is_none() {
        return None;
    }
    let listed: Vec<String> = match s.select("model") {
        Some((_, choices)) if !choices.is_empty() => choices.into_iter().map(|(v, _)| v).collect(),
        _ => known.iter().map(|m| m.id.clone()).collect(),
    };
    if listed.is_empty() {
        return Some(format!(
            "{} のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。",
            flavor.name
        ));
    }
    if switch.model.as_ref().is_some_and(|m| !listed.contains(m)) {
        return Some(format!(
            "このモデルは、この working server の {} にありません。",
            flavor.name
        ));
    }
    let effort = switch.agent_effort.as_deref()?;
    // The model the level is for: the one asked for, or the session's.
    let on = switch.model.clone().or_else(|| s.info.model.clone());
    let current = s.select("model").map(|(m, _)| m);
    let levels: Vec<String> = match on {
        // The session's own, as agy said them: none for a model without thought_level.
        Some(m) if current.as_deref() == Some(m.as_str()) => Some(
            s.select("thought_level")
                .map(|(_, c)| c.into_iter().map(|(v, _)| v).collect())
                .unwrap_or_default(),
        ),
        Some(m) => known.iter().find(|k| k.id == m).and_then(|k| k.levels.clone()),
        None => None,
    }
    .unwrap_or_else(|| flavor.levels());
    (!levels.iter().any(|l| l == effort)).then(|| "この Effort は、このモデルでは選べません。".to_string())
}

/// "2026-12-08T02:32:55Z" (or with a fraction, or an offset) as ms since the epoch.
pub(crate) fn ms_of_iso(s: &str) -> Option<i64> {
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (clock, offset) = match time.find(['Z', '+', '-']) {
        Some(i) => time.split_at(i),
        None => (time, ""),
    };
    let mut c = clock.split(':');
    let (h, min) = (c.next()?.parse::<i64>().ok()?, c.next()?.parse::<i64>().ok()?);
    let sec: f64 = c.next().unwrap_or("0").parse().ok()?;
    let off = match offset {
        "" | "Z" => 0,
        o => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let mut p = o[1..].split(':');
            sign * (p.next()?.parse::<i64>().ok()? * 60 + p.next().unwrap_or("0").parse::<i64>().ok()?)
        }
    };
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some((days * 86_400 + h * 3600 + min * 60 - off * 60) * 1000 + (sec * 1000.0).round() as i64)
}

/// What a tool did, as its result shows: the text agy gave, the files it wrote, or its raw output, `most` of it.
fn result_text(update: &Value, most: usize) -> String {
    let mut parts = Vec::new();
    for c in update.get("content").and_then(Value::as_array).into_iter().flatten() {
        match str_at(c, "type") {
            Some("content") => {
                if let Some(t) = c.get("content").and_then(|c| str_at(c, "text")) {
                    parts.push(t.to_string());
                }
            }
            Some("diff") => parts.push(format!("{} に書き込みました。", str_at(c, "path").unwrap_or(""))),
            _ => {}
        }
    }
    if parts.is_empty()
        && let Some(raw) = update
            .get("rawOutput")
            .filter(|r| r.as_object().is_some_and(|o| !o.is_empty()))
    {
        parts.push(stringify_pretty(raw));
    }
    clip(&parts.join("\n"), most)
}

/// The command a tool's call runs: agy's run_command's CommandLine, or Qwen Code's run_shell_command's command.
pub(crate) fn command_line(update: &Value) -> Option<String> {
    let input = update.get("rawInput").or_else(|| update.get("args"))?;
    str_at(input, "CommandLine")
        .or_else(|| {
            (meta_tool(update) == Some("run_shell_command"))
                .then(|| str_at(input, "command"))
                .flatten()
        })
        .map(String::from)
}

/// The name Qwen Code gives a tool in its call's _meta (agy gives none).
fn meta_tool(update: &Value) -> Option<&str> {
    update.get("_meta").and_then(|m| str_at(m, "toolName"))
}

/// Whether the call is still being prepared, its input not yet given: Qwen Code first tells a call so (_meta.phase
/// "preparing"), then gives its input in a tool_call_update.
fn preparing(update: &Value) -> bool {
    update.get("_meta").and_then(|m| str_at(m, "phase")) == Some("preparing")
}

/// The tool of Gasho's MCP server that agy calls: it names an MCP server's tool within what its own tool is given
/// (`input`).
fn gasho_tool_in(input: &Value) -> Option<&str> {
    str_at(input, "ToolName").filter(|_| str_at(input, "ServerName") == Some(crate::mcp::SERVER_NAME))
}

/// A call of a tool of Gasho's MCP server by agy's own tool for MCP (call_mcp_tool), as the other agents' conversations
/// have it: (mcp__gasho__<tool>, what the tool was given). None for any other call, and for one that is not formed so,
/// which are shown as they are.
fn gasho_call(name: &str, input: &Value) -> Option<(String, Value)> {
    if name != "call_mcp_tool" {
        return None;
    }
    let tool = gasho_tool_in(input).map(str::trim).filter(|t| !t.is_empty())?;
    let given = match input.get("Arguments") {
        None | Some(Value::Null) => json!({}),
        Some(given @ Value::Object(_)) => given.clone(),
        Some(_) => return None,
    };
    Some((format!("mcp__{}__{tool}", crate::mcp::SERVER_NAME), given))
}

/// Names the calls in `entries` as gasho_call does: a gasho-daemon before it kept them as agy told them. An input that
/// was cut is no longer JSON, and its call is left as it is.
fn name_kept_calls(entries: &mut [TranscriptEntry]) {
    for block in entries.iter_mut().flat_map(|e| &mut e.blocks) {
        if let TranscriptBlock::ToolUse { name, input, .. } = block
            && name.as_str() == "call_mcp_tool"
            && let Ok(whole) = serde_json::from_str::<Value>(input)
            && let Some((tool, given)) = gasho_call(name, &whole)
        {
            *name = clip(&tool, MAX_SUMMARY);
            *input = clip(&stringify_pretty(&given), MAX_TOOL);
        }
    }
}

/// What a call of Gasho's g2_check is given, as far as the update tells: agy names the tool as gasho_tool_in reads it,
/// Qwen Code in _meta, and codex-acp as codex_acp::tool_call reads it. None for another tool, and for an update that
/// does not say which it is of.
fn checked_card(codex: bool, update: &Value) -> Option<Value> {
    if codex {
        return crate::codex_acp::tool_call(update)
            .filter(|(name, _, _)| is_check(name))
            .map(|(_, input, _)| input);
    }
    let input = update.get("rawInput").or_else(|| update.get("args"));
    if meta_tool(update).is_some_and(is_check) {
        return Some(input.cloned().unwrap_or(Value::Null));
    }
    let input = input?;
    (gasho_tool_in(input) == Some(crate::g2::CHECK)).then(|| input.get("Arguments").cloned().unwrap_or(Value::Null))
}

/// A tool's call as the conversation shows it: one of Gasho's MCP server under its own name (gasho_call).
pub(crate) fn tool_use(update: &Value) -> Option<TranscriptBlock> {
    let id = str_at(update, "toolCallId")?;
    let title = str_at(update, "title").unwrap_or("");
    let name = str_at(update, "name")
        .filter(|n| !n.is_empty())
        .or_else(|| meta_tool(update))
        .unwrap_or(title);
    let input = update
        .get("rawInput")
        .or_else(|| update.get("args"))
        .cloned()
        .unwrap_or(json!({}));
    let (name, input) = gasho_call(name, &input).unwrap_or_else(|| (name.into(), input));
    Some(TranscriptBlock::ToolUse {
        id: Some(id.into()),
        input: clip(&stringify_pretty(&input), MAX_TOOL),
        name: clip(&name, MAX_SUMMARY),
        sent: None,
        summary: (!title.is_empty()).then(|| clip(title, MAX_SUMMARY)),
    })
}

fn hook_event(id: &str, cwd: &str, event: &str, summary: Option<String>, tool: Option<String>) -> HookEvent {
    HookEvent {
        at: Int(now_ms()),
        automatic: None,
        cwd: Some(cwd.into()),
        event: event.into(),
        notification: None,
        notification_type: tool.is_some().then(|| "permission_prompt".to_string()),
        session_id: id.into(),
        summary,
        tool_name: tool,
    }
}

/// What can be said of an error of agy: a login it asks for, a conversation it does not have, or its message.
fn message_of(flavor: &Flavor, e: &RpcError) -> String {
    match e {
        RpcError::Failed {
            code: Some(-32000),
            message,
            ..
        } if flavor.kind == AgentKind::Qwen && message.contains("Missing credentials") => QWEN_NO_KEY.into(),
        RpcError::Failed { code: Some(-32000), .. } => flavor.login.into(),
        RpcError::Failed { code: Some(-32002), .. } => {
            format!("{} にこの会話がありません（閉じられたか、消えました）。", flavor.name)
        }
        // How the ACP library that agents are written with answers for any exception: why is only in its data.
        RpcError::Failed {
            message,
            data: Some(data),
            ..
        } if message == "Internal error" => str_at(data, "details").unwrap_or(message).into(),
        e => e.to_string(),
    }
}

/// `message_of`, in a line of the log, whose files have what was asked of the agent and the code of its answer.
fn refused_at(flavor: &Flavor, method: &str, e: &RpcError) -> String {
    at_stage(method, e.logged_as(message_of(flavor, e)))
}

/// The clientInfo and clientCapabilities of initialize: Gasho, as itself. Questions come as forms, and a login from
/// the terminal is offered when agy is not logged in. agy is not given the files nor a terminal of this side. A flavor
/// shown as Codex (as_codex) takes subagents as sessions of their own, and is told of compactions.
pub(crate) fn hello(flavor: &Flavor, version: &str) -> Value {
    let mut h = json!({
        "protocolVersion": 1,
        "clientInfo": { "name": "gasho-daemon", "title": "Gasho", "version": version },
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "elicitation": { "form": {} },
            "auth": { "terminal": true },
        },
    });
    if flavor.as_codex {
        h["clientCapabilities"]["subagents"] = json!({});
        // The positions of a session (session-cursors.md): a fork is made at the end of its last turn.
        h["clientCapabilities"]["session"] = json!({ "compaction": {}, "cursors": {} });
    }
    h
}

/// A tool's start or end, told as Claude Code's hooks are (PreToolUse, PostToolUse, PostToolUseFailure).
fn tool_event(id: &str, cwd: &str, event: &str, tool: &str, summary: &str) -> HookEvent {
    HookEvent {
        notification_type: None,
        tool_name: Some(tool.into()),
        ..hook_event(id, cwd, event, Some(clip(summary, MAX_SUMMARY)), None)
    }
}

/// Whether initialize's agentCapabilities offer a capability of sessions (sessionCapabilities.<name>).
fn offers(caps: &Value, name: &str) -> bool {
    caps.pointer(&format!("/sessionCapabilities/{name}"))
        .is_some_and(Value::is_object)
}

impl AgySessions {
    pub fn new(o: AgyOptions) -> Arc<AgySessions> {
        Arc::new_cyclic(|me| AgySessions {
            o,
            inner: Mutex::new(Inner::default()),
            saving: tokio::sync::Mutex::new(()),
            spawning: tokio::sync::Mutex::new(()),
            me: me.clone(),
            exiting: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Starts the agent: in a new relay, with the setting acp-relay (then also the relay's name), else as gasho-daemon's
    /// child. A relay that does not start leaves the agent to run as gasho-daemon's child. Also returns the resolved
    /// account id passed to the process when `AgyOptions::resolve_account` is set.
    async fn spawn_agent(
        &self,
        cwd: &str,
        chat: bool,
        account: Option<&str>,
        instructions: &str,
        read_only: bool,
    ) -> Result<(Option<String>, Arc<AcpRpc>, Option<String>), String> {
        let resolved = self
            .o
            .resolve_account
            .as_ref()
            .map(|f| f(account))
            .filter(|s| !s.is_empty());
        let used = resolved.as_deref().or(account);
        if let Some(r) = self.o.relay.as_ref().filter(|r| (r.on)()) {
            let command = (r.command)(cwd, chat, used, instructions, read_only)?;
            match r.relays.start(self.o.flavor.name, command, self.handler()).await {
                Ok((name, rpc)) => return Ok((Some(name), rpc, resolved)),
                Err(e) => log!("{} runs as gasho-daemon's child: {e}", self.o.flavor.name),
            }
        }
        Ok((
            None,
            (self.o.start)(cwd, chat, used, instructions, read_only, self.handler())?,
            resolved,
        ))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    fn changed(&self) {
        (self.o.changed)();
    }

    fn handler(&self) -> Handler {
        let me = self.me.clone();
        Arc::new(move |rpc: &Arc<AcpRpc>, m: Incoming| {
            if let Some(s) = me.upgrade() {
                s.on_incoming(rpc, m);
            }
        })
    }

    /// The shared process of `account` (Flavor::shared), started and initialized when none runs, with what initialize
    /// said it can do; one start at a time. The process is not ended for want of a session while the Starting lasts. Why
    /// there is none is as a line of the log has it (`util::aside`).
    async fn process(&self, account: Option<&str>, chat: bool) -> Result<(Starting<'_>, Value), String> {
        let _one = self.spawning.lock().await;
        let key = (account.map(String::from), chat);
        {
            let mut inner = self.lock();
            if let Some(p) = inner.procs.get_mut(&key).filter(|p| p.rpc.open()) {
                p.starting += 1;
                let rpc = p.rpc.clone();
                let caps = p.caps.clone();
                return Ok((Starting { sessions: self, rpc }, caps));
            }
        }
        // In no folder of a session's: each session says its own.
        let (relay, rpc, _) = self.spawn_agent(gasho_os::fs::root(), chat, account, "", false).await?;
        let closing = CloseOnDrop::new(&rpc);
        // What it says of a session before the session is known here is kept for it (take_early).
        self.lock().early.push(Early {
            rpc: Some(rpc.clone()),
            heard: Vec::new(),
        });
        let init = match rpc
            .request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
            .await
        {
            Ok(i) => i,
            Err(e) => {
                self.lock().forget_early(&rpc);
                return Err(refused_at(self.o.flavor, "initialize", &e));
            }
        };
        let caps = init.get("agentCapabilities").cloned().unwrap_or(json!({}));
        closing.keep();
        let before = self.lock().procs.insert(
            key,
            Proc {
                rpc: rpc.clone(),
                caps: caps.clone(),
                relay,
                starting: 1,
            },
        );
        // One that had ended.
        if let Some(b) = before {
            b.rpc.close();
        }
        log!(
            "started a process of {} for {}{}",
            self.o.flavor.name,
            account.unwrap_or("the default account"),
            if chat { "'s chats" } else { "" }
        );
        // codex-acp tells the plan's usage limits of the account, as Codex's app-server does on each connection.
        if self.o.flavor.as_codex
            && caps.get("quota").is_some_and(Value::is_object)
            && let Some(me) = self.me.upgrade()
        {
            let (rpc, account) = (rpc.clone(), account.map(String::from));
            tokio::spawn(async move {
                me.read_account(&rpc, account.as_deref()).await;
            });
        }
        Ok((Starting { sessions: self, rpc }, caps))
    }

    /// The relay a shared process runs in.
    fn relay_of(&self, rpc: &Arc<AcpRpc>) -> Option<String> {
        self.lock()
            .procs
            .values()
            .find(|p| Arc::ptr_eq(&p.rpc, rpc))
            .and_then(|p| p.relay.clone())
    }

    /// Ends the shared process `rpc` when nothing uses it: no session has it, and no start is under way on it.
    fn release(&self, rpc: &Arc<AcpRpc>) {
        let unused = {
            let mut inner = self.lock();
            let used = inner.sessions.values().any(|s| s.rpc_is(rpc))
                || inner.procs.values().any(|p| Arc::ptr_eq(&p.rpc, rpc) && p.starting > 0);
            if !used {
                inner.procs.retain(|_, p| !Arc::ptr_eq(&p.rpc, rpc));
                inner.forget_early(rpc);
            }
            !used
        };
        if unused && rpc.open() {
            log!("a process of {} is no longer used", self.o.flavor.name);
            rpc.close();
        }
    }

    // ---- the account's usage limits (as_codex) ----

    /// The account (None: the default) of a shared process.
    fn account_of_process(&self, rpc: &Arc<AcpRpc>) -> Option<Option<String>> {
        self.lock()
            .procs
            .iter()
            .find(|(_, p)| Arc::ptr_eq(&p.rpc, rpc))
            .map(|((account, _), _)| account.clone())
    }

    /// Reads what codex-acp's process `rpc` of `account` says of the account once it starts: the plan its login names
    /// (auth/status), then the plan's usage limits (quota/status).
    async fn read_account(&self, rpc: &Arc<AcpRpc>, account: Option<&str>) {
        let key = account.map(String::from);
        match rpc.request("auth/status", json!({}), Some(REQUEST_TIMEOUT)).await {
            Ok(status) => {
                self.take_plan(&key, &status);
            }
            Err(e) => log!("codex-acp did not tell the login of its account {e}", e = e.logged()),
        }
        match rpc.request("quota/status", json!({}), Some(REQUEST_TIMEOUT)).await {
            Ok(quota) => self.take_quota(rpc, &quota, true),
            Err(e) => log!(
                "codex-acp did not tell the usage limits of its plan {e}",
                e = e.logged()
            ),
        }
    }

    /// Keeps the plan auth/status (or auth/status_update) names for `account`; says whether it named one.
    fn take_plan(&self, account: &Option<String>, status: &Value) -> bool {
        let Some(plan) = crate::accounts::codex_acp_state_of(status).and_then(|s| s.plan) else {
            return false;
        };
        let mut inner = self.lock();
        if let Some(l) = inner.limits.get_mut(account) {
            l.plan = Some(plan.clone());
        }
        inner.plans.insert(account.clone(), plan);
        true
    }

    /// A snapshot of the account's quota (quota/status's answer, `read`, or quota/status_update): shown in its sessions.
    /// An answer leaves none when it tells none (an API key's login); an update that tells none keeps those known.
    fn take_quota(&self, rpc: &Arc<AcpRpc>, quota: &Value, read: bool) {
        let Some(account) = self.account_of_process(rpc) else {
            return;
        };
        let changed = {
            let mut inner = self.lock();
            let plan = inner.plans.get(&account).cloned();
            let limits = crate::codex_limits::limits_of_quota(quota, plan.as_deref(), now_ms());
            let before = inner.limits.get(&account).cloned();
            match limits {
                Some(l) => {
                    inner.limits.insert(account.clone(), l);
                }
                None if read => {
                    inner.limits.remove(&account);
                }
                None => {}
            }
            inner.limits.get(&account) != before.as_ref()
        };
        if changed {
            self.changed();
        }
    }

    /// auth/status_update: the account's plan, kept; a logout told as the agent not logged in.
    fn take_auth(&self, rpc: &Arc<AcpRpc>, status: &Value) {
        let Some(account) = self.account_of_process(rpc) else {
            return;
        };
        if self.take_plan(&account, status) {
            self.changed();
        }
        if crate::accounts::codex_acp_state_of(status)
            .is_some_and(|s| s.status == gasho_protocol::AgentStatus::LoginRequired)
        {
            (self.o.logged_out)(account.as_deref());
        }
    }

    /// The plan's usage limits of `account` read now on codex-acp's process of it (quota/status), while one runs: None
    /// when none does (they are then read on one of the account's own, accounts.rs). Ok(None): it tells none.
    pub async fn read_limits_now(&self, account: &str) -> Option<Result<Option<CodexLimits>, String>> {
        let rpc = {
            let inner = self.lock();
            let key = Some(account.to_string());
            [false, true].iter().find_map(|chat| {
                inner
                    .procs
                    .get(&(key.clone(), *chat))
                    .filter(|p| p.rpc.open() && p.caps.get("quota").is_some_and(Value::is_object))
                    .map(|p| p.rpc.clone())
            })
        }?;
        Some(
            match rpc.request("quota/status", json!({}), Some(REQUEST_TIMEOUT)).await {
                Ok(quota) => {
                    self.take_quota(&rpc, &quota, true);
                    Ok(self.lock().limits.get(&Some(account.to_string())).cloned())
                }
                Err(e) => Err(e.to_string()),
            },
        )
    }

    /// Lets go of the process the session `id` had (it no longer has it). Its own process ends, its conversation first
    /// closed (session/close) when `close`; a shared one closes the conversation when the agent offers session/close,
    /// and ends once no session uses it.
    async fn let_go(&self, id: &str, rpc: Arc<AcpRpc>, close: bool) {
        let close = if self.o.flavor.shared {
            self.lock()
                .procs
                .values()
                .find(|p| Arc::ptr_eq(&p.rpc, &rpc))
                .is_some_and(|p| offers(&p.caps, "close"))
        } else {
            close
        };
        if close
            && rpc.open()
            && let Err(e) = rpc
                .request("session/close", json!({ "sessionId": id }), Some(REQUEST_TIMEOUT))
                .await
        {
            log!(
                "could not close {}'s session {id} {e}",
                self.o.flavor.name,
                e = e.logged()
            );
        }
        if self.o.flavor.shared {
            self.release(&rpc);
        } else {
            rpc.close();
        }
    }

    /// Reads the models the agent offers in `folder` before any session runs, with the account `account` (session/options,
    /// Flavor::options; else as a conversation opens, one opened for it): they are learnt as a session's are. Why they
    /// are not is as a line of the log has it (`util::aside`).
    pub async fn read_models(&self, folder: &str, account: Option<&str>) -> Result<(), String> {
        if !self.o.flavor.options {
            return self.read_opened_models(folder, account).await;
        }
        let (starting, caps) = self.process(account, false).await?;
        if !offers(&caps, "options") {
            return Err(format!(
                "この {} は、開く前にモデルを知らせません。",
                self.o.flavor.name
            ));
        }
        let answer = starting
            .rpc()
            .request("session/options", json!({ "cwd": folder }), Some(REQUEST_TIMEOUT))
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/options", &e))?;
        let learnt = learn(
            &mut self.lock().models,
            answer.get("configOptions").unwrap_or(&Value::Null),
            true,
        );
        if learnt {
            self.models_learnt();
        }
        Ok(())
    }

    /// The models of an agent that says them only as a conversation opens: one in which nothing is said is opened in a
    /// process started for it, and closed.
    async fn read_opened_models(&self, folder: &str, account: Option<&str>) -> Result<(), String> {
        let rpc = (self.o.start)(folder, false, account, "", false, Arc::new(|_: &Arc<AcpRpc>, _| {}))?;
        // Closed also when the reading is given up on (its future dropped by a timeout).
        let _closing = CloseOnDrop::new(&rpc);
        let refused = |method: &str, e: RpcError| {
            if matches!(e, RpcError::Failed { code: Some(-32000), .. }) {
                (self.o.logged_out)(account);
            }
            refused_at(self.o.flavor, method, &e)
        };
        rpc.request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
            .await
            .map_err(|e| refused("initialize", e))?;
        let params = json!({ "cwd": folder, "mcpServers": [] });
        let opened = rpc
            .request("session/new", params, Some(OPEN_TIMEOUT))
            .await
            .map_err(|e| refused("session/new", e))?;
        let learnt = learn(
            &mut self.lock().models,
            opened.get("configOptions").unwrap_or(&Value::Null),
            true,
        );
        if learnt {
            self.models_learnt();
        }
        if let Some(id) = str_at(&opened, "sessionId") {
            self.let_go(id, rpc.clone(), true).await;
        }
        Ok(())
    }

    /// The configOptions a session starts with (Flavor::options): `model`, else that of `defaults`, and the thinking
    /// level nearest to `effort` (else to the default one), as session/options lists them for the folder, which are
    /// learnt as the models. A `model` it does not list is refused; what else it does not list is left out (start says
    /// why).
    async fn initial_options(
        &self,
        rpc: &Arc<AcpRpc>,
        cwd: &str,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<&AgentDefault>,
    ) -> Result<Vec<Value>, String> {
        let listed = match rpc
            .request("session/options", json!({ "cwd": cwd }), Some(REQUEST_TIMEOUT))
            .await
        {
            Ok(a) => a.get("configOptions").cloned().unwrap_or(Value::Null),
            Err(e) => {
                // A model asked for is then looked for once the conversation opens (start).
                log!(
                    "could not read the options of {} {e}",
                    self.o.flavor.name,
                    e = e.logged()
                );
                return Ok(Vec::new());
            }
        };
        let learnt = learn(&mut self.lock().models, &listed, true);
        if learnt {
            self.models_learnt();
        }
        if let Some(problem) = model.and_then(|m| self.model_problem(m, &listed)) {
            return Err(problem);
        }
        let Some(list) = listed.as_array() else {
            return Ok(Vec::new());
        };
        let id_of = |category: &str| {
            list.iter()
                .find(|o| str_at(o, "category") == Some(category))
                .and_then(|o| str_at(o, "id"))
                .map(String::from)
        };
        let mut entries = Vec::new();
        let model = select_of(list, "model").and_then(|(_, choices)| {
            model
                .or_else(|| defaults.and_then(|d| d.model.as_deref()))
                .filter(|m| choices.iter().any(|(v, _)| v == m))
                .map(String::from)
        });
        if let (Some(m), Some(config)) = (&model, id_of("model")) {
            entries.push(json!({ "configId": config, "value": m }));
        }
        let level = effort.or_else(|| defaults.and_then(|d| d.effort.as_deref()));
        if let (Some(l), Some(config)) = (level, id_of("thought_level")) {
            // The levels of the model it starts on, as known; else all of the agent's.
            let on = model.or_else(|| select_of(list, "model").map(|(current, _)| current));
            let choices = self
                .lock()
                .models
                .iter()
                .find(|k| Some(&k.id) == on.as_ref())
                .and_then(|k| k.levels.clone())
                .unwrap_or_else(|| self.o.flavor.levels());
            if let Some(v) = level_for(self.o.flavor.levels, l, &choices) {
                entries.push(json!({ "configId": config, "value": v }));
            }
        }
        Ok(entries)
    }

    /// Why a session cannot start on `model`, given the configOptions (`config`) the agent offers; as a line of the log
    /// has it (`util::aside`).
    fn model_problem(&self, model: &str, config: &Value) -> Option<String> {
        let offered = config
            .as_array()
            .and_then(|list| select_of(list, "model"))
            .map(|(_, choices)| choices)
            .unwrap_or_default();
        crate::codex_sessions::model_problem(self.o.flavor.name, model, offered.iter().map(|(v, _)| v.as_str()))
    }

    /// Where agy's models are kept, beside the sessions.
    fn models_file(&self) -> PathBuf {
        self.o.file.with_file_name(match self.o.flavor.kind {
            AgentKind::Qwen => "qwen-models.json",
            AgentKind::Codex => "codex-acp-models.json",
            _ => "antigravity-models.json",
        })
    }

    /// The models agy offers to switch to, as its sessions told them; None until one has run on this working server, or
    /// they were read without one (read_models).
    pub fn models(&self) -> Option<Vec<AgentModel>> {
        let inner = self.lock();
        (!inner.models.is_empty()).then(|| {
            inner
                .models
                .iter()
                .map(|m| m.agent_model(self.o.flavor.levels))
                .collect()
        })
    }

    /// Loads the sessions kept: none of them runs agy until it is used.
    pub async fn load(self: &Arc<Self>) {
        if let Ok(text) = tokio::fs::read_to_string(self.models_file()).await {
            match serde_json::from_str::<Vec<KnownModel>>(&text) {
                Ok(models) if !models.is_empty() => {
                    self.lock().models = models;
                    (self.o.models_changed)();
                }
                Ok(_) => {}
                Err(e) => log!("could not read {} {}", self.models_file().display(), json_error(&e)),
            }
        }
        let saved: Vec<Saved> = match tokio::fs::read_to_string(&self.o.file).await {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log!("could not read {} {}", self.o.file.display(), json_error(&e));
                Vec::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log!("could not read {} {e}", self.o.file.display());
                Vec::new()
            }
        };
        let ids: Vec<(String, u64)> = {
            let mut inner = self.lock();
            saved
                .into_iter()
                .map(|mut s| {
                    inner.serial += 1;
                    let serial = inner.serial;
                    let id = s.session_id.clone();
                    if self.o.flavor.kind == AgentKind::Antigravity {
                        name_kept_calls(&mut s.entries);
                    }
                    let mut session = Session::new(serial, s, self.o.flavor.kind);
                    // A model without thinking levels shows none (the level is kept for when it switches back).
                    let model = session.saved.model.as_deref();
                    if inner
                        .models
                        .iter()
                        .any(|m| Some(m.id.as_str()) == model && m.levels == Some(Vec::new()))
                    {
                        session.info.agent_effort = None;
                        session.info.effort = None;
                    }
                    inner.sessions.insert(id.clone(), session);
                    (id, serial)
                })
                .collect()
        };
        self.attach_relays(&ids).await;
        self.tell_cut(&ids).await;
        for (id, serial) in &ids {
            self.describe(id, *serial).await;
        }
        if !ids.is_empty() {
            log!("loaded {} sessions of {}", ids.len(), self.o.flavor.name);
            self.changed();
        }
        // Inputs kept from before are sent once their sessions start again.
        for (id, _) in ids {
            if self.lock().sessions.get(&id).is_some_and(|s| !s.saved.queue.is_empty()) {
                self.wake(&id);
            }
        }
    }

    /// Says that their turn was cut, in the sessions loaded whose turn was under way as gasho-daemon ended and that no
    /// relay goes on with. It is kept before it is told, so that it is told once.
    async fn tell_cut(&self, ids: &[(String, u64)]) {
        let why = self.o.flavor.turn_cut();
        let cut: Vec<_> = {
            let mut inner = self.lock();
            ids.iter()
                .filter_map(|(id, serial)| {
                    let s = inner.session(id, *serial)?;
                    if !std::mem::take(&mut s.saved.turn) || s.rpc.is_some() {
                        return None;
                    }
                    // Marked as interrupted: Gasho shows no other word of a turn's end in its conversation.
                    let said = s.record(
                        TranscriptEntryRole::System,
                        vec![TranscriptBlock::Text {
                            text: why.clone(),
                            cards: None,
                        }],
                        true,
                    );
                    let event = hook_event(id, &s.info.cwd, "StopFailure", Some(why.clone()), None);
                    Some((id, said, event))
                })
                .collect()
        };
        if cut.is_empty() {
            return;
        }
        self.save().await;
        for (id, said, event) in cut {
            log!("the turn of {}'s session {id} was cut", self.o.flavor.name);
            self.appended(id, said.into_iter().collect());
            (self.o.event)(event);
        }
    }

    /// Attaches again to the relays the sessions loaded ran in, and stops those no session of these runs in. A session
    /// whose relay is gone, or speaks a protocol this gasho-daemon does not, hibernates (that relay is stopped).
    async fn attach_relays(self: &Arc<Self>, ids: &[(String, u64)]) {
        let mut by_relay: indexmap::IndexMap<String, Vec<(String, u64)>> = indexmap::IndexMap::new();
        {
            let inner = self.lock();
            for (id, serial) in ids {
                if let Some(r) = inner.sessions.get(id).and_then(|s| s.saved.relay.as_ref()) {
                    by_relay.entry(r.name.clone()).or_default().push((id.clone(), *serial));
                }
            }
        }
        let Some(relay) = &self.o.relay else {
            for sessions in by_relay.values() {
                self.relay_gone(sessions);
            }
            return;
        };
        for name in relay.relays.names() {
            if !by_relay.contains_key(&name) {
                log!(
                    "stopping the relay {name} of {}: no session runs in it",
                    self.o.flavor.name
                );
                relay.relays.stop(&name).await;
            }
        }
        for (name, sessions) in by_relay {
            match relay.relays.attach(self.o.flavor.name, &name, self.handler()).await {
                Ok(a) => self.attached(&name, a, &sessions),
                Err(e) => {
                    match e {
                        AttachError::Gone => log!("the relay {name} of {} has ended", self.o.flavor.name),
                        AttachError::Unsupported(hello) => {
                            log!(
                                "stopping the relay {name} of {}: it speaks the protocol {} of gasho-daemon {}",
                                self.o.flavor.name,
                                hello.protocol,
                                hello.version
                            );
                            relay.relays.stop(&name).await;
                        }
                        AttachError::Failed(e) => {
                            log!("stopping the relay {name} of {}: {e}", self.o.flavor.name);
                            relay.relays.stop(&name).await;
                        }
                    }
                    self.relay_gone(&sessions);
                }
            }
        }
    }

    /// No relay goes on with these sessions: what one was writing as the gasho-daemon before ended stays the entry it
    /// was kept as, and is told now.
    fn relay_gone(&self, sessions: &[(String, u64)]) {
        let written: Vec<(&String, TranscriptEntry)> = {
            let mut inner = self.lock();
            sessions
                .iter()
                .filter_map(|(id, serial)| {
                    let saved = &mut inner.session(id, *serial)?.saved;
                    saved.relay.take().filter(|r| r.writing)?;
                    Some((id, saved.entries.last()?.clone()))
                })
                .collect()
        };
        for (id, entry) in written {
            self.appended(id, vec![entry]);
        }
    }

    /// The sessions of a relay attached to again go on: with what was kept of them, the turn the prompt sent before
    /// goes on in, and, when the relay could not keep all that agy said meanwhile, a word of what is missing.
    fn attached(self: &Arc<Self>, name: &str, a: Attached, sessions: &[(String, u64)]) {
        let Attached {
            rpc,
            hello,
            mut adopted,
            reading,
        } = a;
        let mut turns = Vec::new();
        let mut gaps = Vec::new();
        // What could not be kept is read again from the agent, once its turn is over, where it can be read (codex-acp's
        // _session/read): else the conversation says something is missing.
        let reread = hello.lost && self.o.flavor.as_codex;
        let mut rereads = Vec::new();
        let mut quota = None;
        {
            let mut inner = self.lock();
            // A shared process (Flavor::shared) is the account's again: the sessions started from now on run in it.
            if self.o.flavor.shared
                && let Some(key) = sessions.iter().find_map(|(id, serial)| {
                    inner
                        .session(id, *serial)
                        .map(|s| (s.saved.account.clone(), s.saved.profile.is_some()))
                })
            {
                let caps = hello
                    .initialize
                    .as_ref()
                    .and_then(|i| i.get("agentCapabilities"))
                    .cloned()
                    .unwrap_or(json!({}));
                // codex-acp's usage limits of the account, read as when its process starts (process).
                if self.o.flavor.as_codex && caps.get("quota").is_some_and(Value::is_object) {
                    quota = Some(key.0.clone());
                }
                inner.procs.insert(
                    key,
                    Proc {
                        rpc: rpc.clone(),
                        caps,
                        relay: Some(name.to_string()),
                        starting: 0,
                    },
                );
                inner.early.push(Early {
                    rpc: Some(rpc.clone()),
                    heard: Vec::new(),
                });
            }
            for (id, serial) in sessions {
                let Some(s) = inner.session(id, *serial) else { continue };
                s.rpc = Some(rpc.clone());
                s.hibernated = false;
                s.resume_error = None;
                s.take_kept();
                for m in &hello.inflight {
                    if m.get("method").and_then(Value::as_str) == Some("session/prompt")
                        && m.pointer("/params/sessionId").and_then(Value::as_str) == Some(id.as_str())
                        && let Some(answer) = m.get("id").and_then(Value::as_u64).and_then(|n| adopted.remove(&n))
                    {
                        s.prompts += 1;
                        s.turn = Some(s.prompts);
                        turns.push((id.clone(), *serial, s.prompts, answer));
                    }
                }
                if reread {
                    // The turn under way is read again as it ends; one that has ended, at once.
                    if !turns.iter().any(|(t, ..)| t == id) {
                        rereads.push((id.clone(), *serial));
                    }
                } else if hello.lost {
                    let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
                    appended.extend(s.record(
                        TranscriptEntryRole::System,
                        vec![TranscriptBlock::Text {
                            cards: None,
                            text: RELAY_GAP.into(),
                        }],
                        false,
                    ));
                    gaps.push((id.clone(), appended));
                }
                s.status();
            }
        }
        // What the relay gives again is heard by the sessions, now theirs.
        reading.go();
        for (id, serial, prompt, answer) in turns {
            let me = self.clone();
            let closed = self.o.flavor.disconnected();
            tokio::spawn(async move {
                let answer = answer.await.unwrap_or(Err(RpcError::Closed(closed)));
                me.turn_ended(&id, serial, prompt, answer).await;
                if reread {
                    me.read_again(&id, serial).await;
                }
            });
        }
        for (id, serial) in sessions {
            self.schedule_sandbox_probe(id, *serial);
        }
        for (id, serial) in rereads {
            let me = self.clone();
            tokio::spawn(async move { me.read_again(&id, serial).await });
        }
        if let Some(account) = quota {
            let (me, rpc) = (self.clone(), rpc.clone());
            tokio::spawn(async move { me.read_account(&rpc, account.as_deref()).await });
        }
        for (id, appended) in gaps {
            self.appended(&id, appended);
        }
        log!(
            "attached again to the relay {name} of {} (gasho-daemon {}): {} sessions go on",
            self.o.flavor.name,
            hello.version,
            sessions.len()
        );
    }

    /// What the agent said while gasho-daemon was away, past what its relay kept: the last turn Gasho has, as the agent
    /// gives it when read again (read_conversation), after a word of why it is there again. Else (it cannot be read)
    /// the conversation says something is missing.
    async fn read_again(self: &Arc<Self>, id: &str, serial: u64) {
        let read = self.read_conversation(id).await;
        let appended = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            match read {
                Ok(replayed) => {
                    let again = last_turn_again(&s.saved.entries, s.saved.dropped_said, replayed);
                    appended.extend(s.record(
                        TranscriptEntryRole::System,
                        vec![TranscriptBlock::Text {
                            cards: None,
                            text: RELAY_READ_AGAIN.into(),
                        }],
                        false,
                    ));
                    let at = now_ms();
                    for (i, e) in again.into_iter().enumerate() {
                        let e = TranscriptEntry {
                            uuid: format!("{id}:again:{at}:{i}"),
                            ..e
                        };
                        s.keep(e.clone());
                        appended.push(e);
                    }
                }
                Err(e) => {
                    log!(
                        "could not read {}'s session {id} again after its relay: {e}",
                        self.o.flavor.name,
                        e = aside(&e)
                    );
                    appended.extend(s.record(
                        TranscriptEntryRole::System,
                        vec![TranscriptBlock::Text {
                            cards: None,
                            text: RELAY_GAP.into(),
                        }],
                        false,
                    ));
                }
            }
            appended
        };
        self.appended(id, appended);
        self.save().await;
    }

    /// gasho-daemon ends (an update, or the service stopped): the relays go on, and keep what agy says for the
    /// gasho-daemon that starts next. The sessions are saved with their relays and what is being written, which the next
    /// one goes on with: the browsers are told of it once it is whole, as they do not take an entry again.
    pub async fn detach_all(&self) {
        self.exiting.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut relayed: Vec<Arc<AcpRpc>> = Vec::new();
        for rpc in self.lock().sessions.values().filter_map(|s| s.rpc.clone()) {
            if rpc.relayed() && !relayed.iter().any(|r| Arc::ptr_eq(r, &rpc)) {
                relayed.push(rpc);
            }
        }
        futures_util::future::join_all(relayed.iter().map(|r| r.detach())).await;
        self.save().await;
    }

    /// The agent the sessions run.
    pub fn flavor(&self) -> &'static Flavor {
        self.o.flavor
    }

    pub fn has(&self, id: &str) -> bool {
        self.lock().sessions.contains_key(id)
    }

    pub fn cwd_of(&self, id: &str) -> Option<String> {
        self.lock().sessions.get(id).map(|s| s.info.cwd.clone())
    }

    /// Whether the orchestration tools of the session `id` answer (Tools::orchestration), or the person has switched
    /// them off; None without them.
    pub fn orchestration(&self, id: &str) -> Option<bool> {
        self.lock().sessions.get(id)?.orchestration()
    }

    /// What the session `id` is kept to, as a subtask that another session gave.
    pub fn subtask(&self, id: &str) -> Option<Subtask> {
        self.lock().sessions.get(id)?.saved.subtask.clone()
    }

    /// The usage limit that the last turn of the session `id` stopped at, as far as its agent told it.
    pub fn stopped_at_limit(&self, id: &str) -> Option<Hit> {
        let inner = self.lock();
        let s = inner.sessions.get(id)?;
        if self.o.flavor.kind != AgentKind::Antigravity {
            return s.spent.clone();
        }
        // Kept with the conversation, so also after gasho-daemon started again.
        let last = s
            .saved
            .entries
            .last()
            .filter(|e| e.role == TranscriptEntryRole::Assistant)?;
        let said = last.blocks.iter().rev().find_map(|b| match b {
            TranscriptBlock::Text { text, .. } => Some(text),
            _ => None,
        })?;
        let at = last.ts.as_deref().and_then(crate::js::date_parse);
        antigravity_hit(said, at.unwrap_or_else(now_ms))
    }

    /// Whether the session `id` is a subtask in a mode that may go further than what it is kept to, after its own
    /// could not be set.
    fn unkept(&self, id: &str) -> bool {
        self.lock().sessions.get(id).is_some_and(|s| {
            let asks = s.select("mode").is_some_and(|(current, _)| asks_about_each(&current));
            s.saved.subtask.is_some() && !asks
        })
    }

    /// How far the session `id` goes without asking the person, by the mode it is in; one of Codex's that does not run, by
    /// the one it is put in when it is opened again.
    pub fn access(&self, id: &str) -> Access {
        let mode = self.lock().sessions.get(id).and_then(|s| match s.info.agent {
            Some(AgentKind::Codex) if !s.runs() => s.permission_mode(),
            _ => s.mode(),
        });
        Access::of_acp(mode.as_deref())
    }

    /// The account of Antigravity the session `id` actually runs with, or `None` when `id` is not a session here.
    pub fn session_account(&self, id: &str) -> Option<SessionAccount> {
        let inner = self.lock();
        let s = inner.sessions.get(id)?;
        if s.rpc.is_some() {
            Some(match &s.running_account {
                Some(acc) => SessionAccount::Running(acc.clone()),
                None => SessionAccount::UnknownRunning,
            })
        } else {
            Some(SessionAccount::Hibernated(s.saved.account.clone()))
        }
    }

    /// Whether the session `id` was started with the tables of a reply (Tools::table).
    pub fn has_tables(&self, id: &str) -> bool {
        self.lock().sessions.get(id).is_some_and(|s| s.saved.tools.table)
    }

    /// Whether the session `id` was started with the browser tools (Tools::browser).
    pub fn has_browser(&self, id: &str) -> bool {
        self.lock().sessions.get(id).is_some_and(|s| s.saved.tools.browser)
    }

    /// Whether the session `id` was started with the interactive cards of a reply (Tools::g2rusl).
    pub fn has_g2rusl(&self, id: &str) -> bool {
        self.lock().sessions.get(id).is_some_and(|s| s.saved.tools.g2rusl)
    }

    /// Whether the session `id` was started without the screen tools (Tools::no_screen).
    pub fn has_no_screen(&self, id: &str) -> bool {
        self.lock().sessions.get(id).is_some_and(|s| s.saved.tools.no_screen)
    }

    /// Makes `parent` the session that started those among `ids`, for good.
    pub async fn set_parent(&self, ids: &[String], parent: &SessionParent) {
        let any = {
            let mut inner = self.lock();
            let mut any = false;
            for id in ids {
                if let Some(s) = inner.sessions.get_mut(id) {
                    s.saved.launched_by = Some(parent.clone());
                    s.info.launched_by = Some(parent.clone());
                    any = true;
                }
            }
            any
        };
        if any {
            self.save().await;
        }
    }

    /// The sessions, running or hibernated, that run with the account of Antigravity `account`.
    pub fn sessions_with_account(&self, account: &str) -> Vec<String> {
        self.lock()
            .sessions
            .values()
            .filter(|s| s.saved.account.as_deref() == Some(account) || s.running_account.as_deref() == Some(account))
            .map(|s| s.info.session_id.clone())
            .collect()
    }

    /// Makes the session `id` run with `account` from its next start (refused while its agy runs with another).
    pub async fn set_account(&self, id: &str, account: Option<String>) -> Result<(), String> {
        {
            let mut inner = self.lock();
            let s = inner.sessions.get_mut(id).ok_or(NO_SESSION)?;
            if s.saved.account == account {
                return Ok(());
            }
            if s.rpc.is_some() || s.opening.is_some() {
                return Err("動いているセッションは、アカウントを替えて再開できません。".into());
            }
            s.saved.account.clone_from(&account);
            s.info.account = account;
        }
        self.save().await;
        self.changed();
        Ok(())
    }

    /// Moves the sessions of the account `from` (logged out) to `to`: their agy stops (each hibernates, its turn
    /// stopped) and starts again with `to` when used. Gives how many turns stopped.
    pub async fn move_account(&self, from: &str, to: Option<String>) -> usize {
        let (stopped, closing) = {
            let mut inner = self.lock();
            let mut stopped = 0;
            let mut closing = Vec::new();
            for s in inner
                .sessions
                .values_mut()
                .filter(|s| s.saved.account.as_deref() == Some(from) || s.running_account.as_deref() == Some(from))
            {
                if s.turn.is_some() {
                    stopped += 1;
                }
                closing.extend(s.rpc.clone());
                if s.saved.account.as_deref() == Some(from) {
                    s.saved.account.clone_from(&to);
                    s.info.account.clone_from(&to);
                }
            }
            (stopped, closing)
        };
        for rpc in closing {
            rpc.close();
        }
        self.save().await;
        self.changed();
        stopped
    }

    /// The inputs still to be sent: an update waits for them. A hibernated session's are saved with it, unless it is
    /// coming back and they are about to be sent.
    pub fn waiting_inputs(&self) -> usize {
        self.lock()
            .sessions
            .values()
            .filter(|s| !s.hibernated || s.opening.is_some())
            .map(|s| s.saved.queue.len())
            .sum()
    }

    pub fn sessions(&self) -> Vec<SessionInfo> {
        let inner = self.lock();
        inner
            .sessions
            .values()
            .map(|s| {
                let mut info = s.info.clone();
                info.sandbox_problem.clone_from(&s.sandbox_problem);
                info.orchestration = s.orchestration().filter(|on| *on);
                info.permissions = s.permissions();
                if self.o.flavor.as_codex {
                    info.codex_limits = inner.limits.get(&s.saved.account).cloned();
                }
                info.pending_inputs = (!s.saved.queue.is_empty()).then_some(Int(s.saved.queue.len() as i64));
                info.queued_inputs = Some(Self::waiting_of(s));
                info.permission_requests =
                    (!s.pending.is_empty()).then(|| s.pending.values().map(|p| p.info.clone()).collect());
                if s.hibernated {
                    info.status = SessionStatus::Idle;
                    info.hibernation = Some(if s.opening.is_some() {
                        SessionInfoHibernation::Resuming
                    } else {
                        SessionInfoHibernation::Hibernated
                    });
                    info.resume_error.clone_from(&s.resume_error);
                }
                info
            })
            .collect()
    }

    /// The requests the session waits on, as `gasho-daemon session list` tells them: its permission_requests, with the
    /// questions of those that ask them as a permission (Pending::questions).
    pub fn asked(&self, id: &str) -> Vec<PermissionRequestInfo> {
        let inner = self.lock();
        let pending = inner.sessions.get(id).into_iter().flat_map(|s| s.pending.values());
        pending
            .map(|p| PermissionRequestInfo {
                questions: p.questions.clone().or_else(|| p.info.questions.clone()),
                ..p.info.clone()
            })
            .collect()
    }

    // ---- starting ----

    #[cfg(test)]
    pub async fn launch(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        parent: Option<SessionParent>,
    ) -> Result<String, String> {
        let options = StartOptions::default();
        self.start(cwd, name, effort, None, None, parent, false, &options, None)
            .await
            .map(|(id, _)| id)
    }

    /// Starts a session in `cwd`: a process of agy, and a new conversation of it, with the rule of the sessions Gasho
    /// starts. It runs on `model` if given (when agy does not offer it, or does not switch to it, no session starts), else
    /// on the model of `defaults` (agent.defaults) when agy offers it, at the thinking level nearest to `effort` (one of
    /// Claude Code's), else to the default one. Returns the session's id, and a warning when a default was left out or the
    /// default model or the thinking level could not be set. `chat`: a chat (chat.rs), which has the web only and is
    /// started without the rule of the sessions Gasho starts (it can do nothing the rule is about).
    /// `account`: the account of Antigravity it runs with, kept (None: the default, not kept). A subtask
    /// (StartOptions::subtask) has none of `defaults`, which are for the person's own sessions.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<&AgentDefault>,
        parent: Option<SessionParent>,
        chat: bool,
        options: &StartOptions,
        account: Option<String>,
    ) -> Result<(String, Option<String>), String> {
        let defaults = defaults.filter(|_| options.subtask.is_none());
        // An effort level of Claude Code's, or a level of the agent's by its name ("none", Codex's "minimal").
        if let Some(e) = effort
            && e.parse::<EffortLevel>().is_err()
            && !self.o.flavor.levels.contains(&e)
        {
            return Err(format!(
                "この Effort は選べません：{e}（low・medium・high・xhigh・max のどれか）"
            ));
        }
        // Gasho's MCP server and the rule on its tools: the session keeps them.
        // A chat has the web only, so it has neither.
        let tools = match &self.o.mcp {
            Some(_) if !chat => (self.o.mcp_tools)().asked(options),
            _ => Tools::default(),
        };
        // The key of this start, for the tools gasho-daemon answers: bound to the session once agy names it.
        let mcp = self.server(tools, None);
        let tools = mcp.as_ref().map_or_else(Tools::default, |m| m.tools);
        let instructions = if chat {
            String::new()
        } else {
            (self.o.instructions)(tools)
        };
        let given = if self.o.flavor.prompt_in_meta || self.o.flavor.system_prompt {
            ""
        } else {
            &instructions
        };
        let shared = self.o.flavor.shared;
        let writes_refused = self.writes_refused(options.subtask.as_ref());
        // A shared process (Flavor::shared) is the account's, initialized already; else the session's own.
        let (starting, relay, rpc, caps, resolved) = if shared {
            let (starting, caps) = self.process(account.as_deref(), chat).await?;
            let rpc = starting.rpc();
            (Some(starting), self.relay_of(&rpc), rpc, Some(caps), None)
        } else {
            let (relay, rpc, resolved) = self
                .spawn_agent(cwd, chat, account.as_deref(), given, writes_refused)
                .await?;
            // agy says nothing before it is asked: what it says from initialize on is kept until the session is added.
            self.lock().early.push(Early {
                rpc: Some(rpc.clone()),
                heard: Vec::new(),
            });
            (None, relay, rpc, None, resolved)
        };
        // A process of its own is closed unless the session is added (also when the launch is given up on).
        let closing = (!shared).then(|| CloseOnDrop::new(&rpc));
        let opened = async {
            let caps = match caps {
                Some(c) => c,
                None => rpc
                    .request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
                    .await
                    .map_err(|e| refused_at(self.o.flavor, "initialize", &e))?
                    .get("agentCapabilities")
                    .cloned()
                    .unwrap_or(json!({})),
            };
            let mut params = json!({ "cwd": cwd, "mcpServers": servers_of(mcp.as_ref()) });
            if self.o.flavor.prompt_in_meta && !instructions.is_empty() {
                params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": instructions } } });
            }
            if self.o.flavor.system_prompt && !instructions.is_empty() {
                params["systemPrompt"] = system_prompt(&instructions);
            }
            if self.o.flavor.options && offers(&caps, "options") {
                let entries = self.initial_options(&rpc, cwd, effort, model, defaults).await?;
                if !entries.is_empty() {
                    params["configOptions"] = json!(entries);
                }
            }
            rpc.request("session/new", params, Some(OPEN_TIMEOUT))
                .await
                .map_err(|e| {
                    if matches!(e, RpcError::Failed { code: Some(-32000), .. }) {
                        (self.o.logged_out)(account.as_deref());
                    }
                    refused_at(self.o.flavor, "session/new", &e)
                })
        }
        .await;
        let opened = opened.and_then(|o| match str_at(&o, "sessionId").filter(|s| !s.is_empty()) {
            Some(id) => Ok((id.to_string(), o)),
            None => Err(format!("{} がセッションの ID を返しませんでした。", self.o.flavor.name)),
        });
        // An agent without session/options says which models it offers only as a conversation opens: one opened in vain
        // is closed again.
        let opened = match opened {
            Ok((id, o)) => {
                let config = o.get("configOptions").unwrap_or(&Value::Null);
                match model.and_then(|m| self.model_problem(m, config)) {
                    Some(problem) => {
                        let learnt = learn(&mut self.lock().models, config, true);
                        if learnt {
                            self.models_learnt();
                        }
                        self.let_go(&id, rpc.clone(), true).await;
                        Err(problem)
                    }
                    None => Ok((id, o)),
                }
            }
            Err(e) => Err(e),
        };
        let (id, opened) = match opened {
            Ok(o) => o,
            Err(e) => {
                if !shared {
                    self.lock().forget_early(&rpc);
                }
                return Err(e);
            }
        };
        if let (Some(key), Some(keys)) = (mcp.as_ref().and_then(GashoMcp::key), &self.o.screen_keys) {
            keys.bind(key, &id);
        }
        let now = now_ms();
        let saved = Saved {
            session_id: id.clone(),
            cwd: cwd.into(),
            name: name.map(String::from),
            auto_name: name.is_none(),
            launched_at: now,
            last_activity_at: now,
            launched_by: parent,
            profile: chat.then(|| crate::chat::word_of(&SessionProfile::Chat).to_string()),
            tools,
            subtask: options.subtask.clone(),
            gassho_mode: options.gassho_mode,
            writes_refused,
            account,
            relay: RelayKept::named(relay, resolved.clone()),
            ..Saved::default()
        };
        let config = opened.get("configOptions").unwrap_or(&Value::Null);
        // Under one lock: what agy says meanwhile is either kept in `early` or heard by the session.
        let (serial, heard, learnt, offered) = {
            let mut inner = self.lock();
            let heard = if shared {
                inner.take_early(&rpc, &id)
            } else {
                inner.forget_early(&rpc)
            };
            inner.serial += 1;
            let serial = inner.serial;
            let mut s = Session::new(serial, saved, self.o.flavor.kind);
            s.apply_config(config, true);
            let offered: Vec<String> = s
                .select("model")
                .map(|(_, c)| c.into_iter().map(|(v, _)| v).collect())
                .unwrap_or_default();
            // agy may have ended already: then the session is kept as hibernated, to start again when used.
            if rpc.open() {
                s.rpc = Some(rpc.clone());
                s.running_account = resolved;
                s.hibernated = false;
            }
            inner.sessions.insert(id.clone(), s);
            let learnt = learn(&mut inner.models, config, true);
            (serial, heard, learnt, offered)
        };
        if let Some(c) = closing {
            c.keep();
        }
        // The session has the process now: the start is over.
        drop(starting);
        if learnt {
            self.models_learnt();
        }
        for m in heard {
            self.on_incoming(&rpc, m);
        }
        // The defaults agy does not offer are left out, and the warning says why.
        let mut why = Vec::new();
        let asked = model;
        let model = asked.or_else(|| {
            defaults.and_then(|d| d.model.as_deref()).filter(|m| {
                let listed = offered.iter().any(|o| o == m);
                if !listed {
                    why.push(format!(
                        "既定のモデル「{m}」は、この working server の {} にないため、使わずに起動しました。",
                        self.o.flavor.name
                    ));
                }
                listed
            })
        });
        // An effort level asked for goes before the default one.
        let level = effort.or_else(|| {
            defaults.and_then(|d| d.effort.as_deref()).filter(|e| {
                let known = level_for(self.o.flavor.levels, e, &self.o.flavor.levels()).is_some();
                if !known {
                    why.push(format!(
                        "既定の Effort「{e}」は、{} の思考レベルにないため、使わずに起動しました。",
                        self.o.flavor.name
                    ));
                }
                known
            })
        });
        let (model_set, level_set) = self.switch(&id, serial, model, level, effort.is_some()).await;
        if let Err(e) = model_set {
            log!("could not set the model of {}'s session {id} {e}", self.o.flavor.name);
            if let Some(m) = asked {
                self.remove(&id).await;
                return Err(format!("モデル「{m}」に切り替えられませんでした：{e}"));
            }
            why.push(format!(
                "モデルを設定できず、{} の既定のモデルで起動しました：{}",
                self.o.flavor.name,
                shown(&e)
            ));
        }
        if let Err(e) = level_set {
            log!(
                "could not set the thinking level of {}'s session {id} {e}",
                self.o.flavor.name
            );
            why.push(format!(
                "思考レベルを設定できず、{} の既定のまま起動しました：{}",
                self.o.flavor.name,
                shown(&e)
            ));
        }
        // Told at the start only: one opened again is put in it again without a word (see open).
        if let Err(e) = self.set_mode(&id, serial).await {
            log!("could not set the mode of {}'s session {id} {e}", self.o.flavor.name);
            // A subtask is not left in a mode that may go further than the session that gave it.
            if self.unkept(&id) {
                self.remove(&id).await;
                return Err(format!("権限のモードを設定できませんでした：{e}"));
            }
            why.push(format!(
                "{} を {} のモードにできず、既定のモードのまま起動しました：{}",
                self.o.flavor.name,
                self.o.flavor.mode.unwrap_or_default(),
                shown(&e)
            ));
        }
        let warning = (!why.is_empty()).then(|| why.join("\n"));
        self.describe(&id, serial).await;
        self.save().await;
        self.changed();
        self.schedule_sandbox_probe(&id, serial);
        Ok((id, warning))
    }

    /// Sets the thinking level nearest to `effort`, and remembers it to set it again. A model without thinking levels
    /// is left as it is: refused when the level is `asked` for, else (one set again) without a word, the level kept for
    /// a model that has them. Why not, as a line of the log has it (`util::aside`).
    async fn set_level(&self, id: &str, serial: u64, effort: &str, asked: bool) -> Result<(), String> {
        let (rpc, config_id, level) = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            let Some((current, choices)) = s.select("thought_level") else {
                return if asked {
                    Err("このモデルには、思考レベルがありません。".into())
                } else {
                    Ok(())
                };
            };
            let values: Vec<String> = choices.into_iter().map(|(v, _)| v).collect();
            let level = level_for(self.o.flavor.levels, effort, &values)
                .ok_or_else(|| format!("この思考レベルは選べません：{}", aside(effort)))?;
            s.saved.level = Some(level.clone());
            if current == level {
                return Ok(());
            }
            let rpc = s
                .rpc
                .clone()
                .filter(|r| r.open())
                .ok_or_else(|| self.o.flavor.disconnected())?;
            (
                rpc,
                s.config_id("thought_level").unwrap_or("thought_level".into()),
                level,
            )
        };
        let answer = rpc
            .request(
                "session/set_config_option",
                json!({ "sessionId": id, "configId": config_id, "value": level }),
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/set_config_option", &e))?;
        self.take_config(id, serial, answer.get("configOptions").unwrap_or(&Value::Null), true);
        self.changed();
        Ok(())
    }

    /// Whether the hooks of the agy of a session kept to `subtask` are to be told to refuse its writes.
    fn writes_refused(&self, subtask: Option<&Subtask>) -> bool {
        subtask.is_some_and(|t| t.writes_refused(self.o.flavor.kind))
    }

    /// The mode the session is kept to as a subtask. That its writes are refused takes both an agy told so and the hook.
    fn kept_mode(&self, id: &str) -> Option<&'static str> {
        let (subtask, told) = {
            let inner = self.lock();
            let saved = &inner.sessions.get(id)?.saved;
            (saved.subtask.clone()?, saved.writes_refused)
        };
        // Not under the lock: it reads agy's hooks file.
        Some(subtask.acp_mode(self.o.flavor.kind, told && (self.o.hook_on)()))
    }

    /// Puts the session in the flavor's mode (agy's "auto"; a subtask, in the one it is kept to), unless it is a chat
    /// (which keeps the web-only agent's) or is in it already. Refused when agy offers no such mode, will not switch to
    /// it (agy's "auto" needs the sandbox of its terminal), or says after the switch that it is in another one; why, as a
    /// line of the log has it (`util::aside`).
    async fn set_mode(&self, id: &str, serial: u64) -> Result<(), String> {
        let kept = self.kept_mode(id);
        let mode = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            let Some(mode) = kept.or(self.o.flavor.mode) else {
                return Ok(());
            };
            if s.saved.profile.is_some() {
                return Ok(());
            }
            mode
        };
        self.go_to("mode", id, serial, mode, false).await
    }

    /// Puts the session in Plan, or back in the mode it was in before: the one the person chose since, if they did.
    async fn set_plan(&self, id: &str, serial: u64, on: bool) -> Result<(), String> {
        let permitting = self.permitting(id);
        let _held = permitting.lock().await;
        let kept = self.kept_mode(id);
        let (category, mode) = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            let category = s.plan_category();
            let mode = if on {
                PLAN.to_string()
            } else if !s.saved.plan {
                return Ok(());
            } else if category == COLLABORATION {
                "default".to_string()
            } else if let Some(mode) = kept {
                mode.to_string()
            } else {
                // Not known of one that was in Plan already when Gasho first heard of its mode: one that asks.
                let before = s.saved.chosen_mode.as_ref().or(s.saved.before_plan.as_ref());
                before.cloned().unwrap_or_else(|| "default".into())
            };
            (category, mode)
        };
        self.go_to(category, id, serial, &mode, false).await
    }

    /// Puts the session in the agent's `mode`, a choice of its select `category`, unless it is in it already; refused as
    /// set_mode says. `again`: also when it says it is.
    async fn go_to(&self, category: &str, id: &str, serial: u64, mode: &str, again: bool) -> Result<(), String> {
        let (rpc, config_id) = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            let (current, choices) = s
                .select(category)
                .ok_or_else(|| format!("{} にモードの設定がありません。", self.o.flavor.name))?;
            if current == mode && !again {
                return Ok(());
            }
            if !choices.iter().any(|(v, _)| v == mode) {
                return Err(format!(
                    "この {} には {mode} のモードがありません。",
                    self.o.flavor.name
                ));
            }
            let rpc = s
                .rpc
                .clone()
                .filter(|r| r.open())
                .ok_or_else(|| self.o.flavor.disconnected())?;
            (rpc, s.config_id(category).unwrap_or(category.into()))
        };
        let answer = rpc
            .request(
                "session/set_config_option",
                json!({ "sessionId": id, "configId": config_id, "value": mode }),
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/set_config_option", &e))?;
        // The mode is no model: the one the session runs on is kept as it is.
        self.take_config(id, serial, answer.get("configOptions").unwrap_or(&Value::Null), false);
        self.changed();
        // An answer without an error does not say that it switched: the mode it is in now does.
        let mut inner = self.lock();
        let (current, _) = inner
            .session(id, serial)
            .ok_or(NO_SESSION)?
            .select(category)
            .ok_or_else(|| format!("{} にモードの設定がありません。", self.o.flavor.name))?;
        if current != mode {
            return Err(format!(
                "{} が、切り替えのあとも {} のモードのままです。",
                self.o.flavor.name,
                aside(current)
            ));
        }
        Ok(())
    }

    /// The session's own (Session::permitting).
    fn permitting(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let inner = self.lock();
        inner.sessions.get(id).map(|s| s.permitting.clone()).unwrap_or_default()
    }

    /// Puts the session in `mode`, which the person chose for its permissions. Its caller holds its `permitting`. Also
    /// when codex-acp says it is in it: of a conversation it opened again, it tells the nearest of its modes.
    async fn permit(&self, id: &str, serial: u64, mode: &str) -> Result<(), String> {
        self.go_to("mode", id, serial, mode, true).await?;
        if let Some(s) = self.lock().session(id, serial) {
            s.permitted(mode);
        }
        Ok(())
    }

    /// session.setPermissions, of a session of Codex: puts it in one of the modes codex-acp offers it
    /// (SessionPermissions.options), from its next turn on. One that does not run is put in it when it is opened again:
    /// it is changed only once that is written to the file. So is one whose mode is Plan, when it leaves that.
    pub async fn set_permissions(self: &Arc<Self>, id: &str, permission: &str) -> CommandResult {
        let permitting = self.permitting(id);
        let _held = permitting.lock().await;
        let (serial, now, waits) = {
            let inner = self.lock();
            let Some(s) = inner.sessions.get(id) else {
                return error(NO_SESSION);
            };
            if let Some(why) = s.unchangeable() {
                return error(why);
            }
            if !s.saved.mode_options.iter().any(|o| o.id == permission) {
                return error(NOT_OFFERED);
            }
            let waits = !s.runs() || s.mode().as_deref() == Some(PLAN);
            (s.serial, s.permission_mode(), waits)
        };
        let name = self.o.flavor.name;
        if waits {
            if let Err(e) = self.save_with(Some((id, serial, permission))).await {
                log!("could not keep the permissions of {name}'s session {id} {e}");
                return error(format!("権限を保存できなかったため、変えていません：{e}"));
            }
            log!("{name}'s session {id} is {} once it goes on", aside(permission));
            self.changed();
            return result(true);
        }
        let changed = self.permit(id, serial, permission).await;
        match &changed {
            Ok(()) => log!("{name}'s session {id} is {} from its next turn on", aside(permission)),
            Err(e) => {
                log!("could not make {name}'s session {id} {} {e}", aside(permission));
                // Any other is not asked for again.
                if narrows(now.as_deref(), permission)
                    && let Some(s) = self.lock().session(id, serial)
                {
                    s.saved.chosen_mode = Some(permission.into());
                    s.saved.mode_unsettled = true;
                }
            }
        }
        let kept = self.try_save().await;
        self.changed();
        match (changed, kept) {
            (Err(e), _) => error(format!("{name} のセッションの権限を変えられませんでした：{e}")),
            (Ok(()), Err(e)) => {
                log!("could not keep the permissions of {name}'s session {id} {e}");
                CommandResult {
                    warning: Some(format!("{NOT_KEPT}：{e}")),
                    ..result(true)
                }
            }
            (Ok(()), Ok(())) => result(true),
        }
    }

    /// Switches the session to agy's `model`, and remembers it to set it again. Why not, as a line of the log has it
    /// (`util::aside`): the model may be one that agy named, as it is set again.
    async fn set_model(&self, id: &str, serial: u64, model: &str) -> Result<(), String> {
        let (rpc, config_id) = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            let (current, choices) = s
                .select("model")
                .ok_or_else(|| format!("{} にモデルの設定がありません。", self.o.flavor.name))?;
            if !choices.iter().any(|(v, _)| v == model) {
                return Err(format!(
                    "このモデルは、この {} にありません：{}",
                    self.o.flavor.name,
                    aside(model)
                ));
            }
            s.saved.model = Some(model.into());
            if current == model {
                return Ok(());
            }
            let rpc = s
                .rpc
                .clone()
                .filter(|r| r.open())
                .ok_or_else(|| self.o.flavor.disconnected())?;
            (rpc, s.config_id("model").unwrap_or("model".into()))
        };
        let answer = rpc
            .request(
                "session/set_config_option",
                json!({ "sessionId": id, "configId": config_id, "value": model }),
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/set_config_option", &e))?;
        let config = answer.get("configOptions").unwrap_or(&Value::Null);
        self.take_config(id, serial, config, true);
        // agy keeps the level, or takes the nearest below that the new model has: what it says stands.
        if let Some(s) = self.lock().session(id, serial)
            && let Some((level, _)) = s.select("thought_level")
        {
            s.saved.level = Some(level);
        }
        self.changed();
        Ok(())
    }

    /// Switches the session to `model`, then to the thinking level nearest to `level`; without a level, agy's (it keeps
    /// the one it had, or takes the nearest below). `asked`: the level was asked for (not one set again). Says how each
    /// went (see set_model and set_level).
    async fn switch(
        &self,
        id: &str,
        serial: u64,
        model: Option<&str>,
        level: Option<&str>,
        asked: bool,
    ) -> (Result<(), String>, Result<(), String>) {
        let model_set = match model {
            Some(m) => self.set_model(id, serial, m).await,
            None => Ok(()),
        };
        let level_set = match level {
            Some(l) => self.set_level(id, serial, l, asked).await,
            None => Ok(()),
        };
        (model_set, level_set)
    }

    /// Takes configOptions agy gave a session (see apply_config), and learns its models from them.
    fn take_config(&self, id: &str, serial: u64, options: &Value, remember: bool) {
        let (learnt, moved) = {
            let mut inner = self.lock();
            let Inner { sessions, models, .. } = &mut *inner;
            let (mut fresh, mut moved) = (false, false);
            if let Some(s) = sessions.get_mut(id).filter(|s| s.serial == serial) {
                fresh = without_levels(&s.config);
                let before = s.mode();
                s.apply_config(options, remember);
                moved = s.mode() != before;
                if moved {
                    s.forget_sandbox_check();
                }
            }
            (learn(models, options, fresh), moved)
        };
        if learnt {
            self.models_learnt();
        }
        if moved {
            self.schedule_sandbox_probe(id, serial);
        }
    }

    /// Probes the session's sandbox anew without waiting for it (AgyOptions::sandbox_probe): why it did not start, if
    /// so, shows with the session. What an earlier probe tells is left out from here on. A session without a sandbox to
    /// probe shows no problem.
    fn schedule_sandbox_probe(&self, id: &str, serial: u64) {
        let (Some(probe), Some(me)) = (&self.o.sandbox_probe, self.me.upgrade()) else {
            return;
        };
        let (cleared, asked) = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            match s.sandbox_to_probe() {
                Some(mode) => {
                    s.sandbox_check_gen += 1;
                    let (cwd, account) = (s.info.cwd.clone(), s.saved.account.clone());
                    (false, Some((s.sandbox_check_gen, mode, cwd, account)))
                }
                None => (s.forget_sandbox_check(), None),
            }
        };
        if cleared {
            self.changed();
        }
        let Some((check, mode, cwd, account)) = asked else {
            return;
        };
        let (probe, id) = (probe.clone(), id.to_string());
        tokio::spawn(async move {
            let probed = probe(mode, &cwd, account.as_deref()).await;
            let changed = me
                .lock()
                .session(&id, serial)
                .filter(|s| s.sandbox_check_gen == check && s.sandbox_to_probe().is_some())
                .is_some_and(|s| probed.take_into(&id, &mut s.sandbox_problem));
            if changed {
                me.changed();
            }
        });
    }

    /// What is known of agy's models changed: it is kept, and told.
    fn models_learnt(&self) {
        (self.o.models_changed)();
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(async move { me.save_models().await });
        }
    }

    /// Makes sure the session's agy runs: starts it and goes on with the conversation (session/resume, else
    /// session/load), once however often it is asked for. `load` loads it again, keeping what agy replays when Gasho
    /// has none of it (a past conversation opened again).
    async fn ensure(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let opening = {
            let mut inner = self.lock();
            let s = inner.sessions.get_mut(id).ok_or(NO_SESSION)?;
            if s.connected() {
                return Ok(());
            }
            match &s.opening {
                Some(o) => o.clone(),
                None => {
                    let me = self.clone();
                    let (id, serial) = (id.to_string(), s.serial);
                    let o: Opening = async move { me.open(&id, serial).await }.boxed().shared();
                    s.opening = Some(o.clone());
                    o
                }
            }
        };
        self.changed();
        let r = opening.clone().await;
        // Only this start's mark: another may have begun since (after this one failed).
        if let Some(s) = self.lock().sessions.get_mut(id)
            && s.opening.as_ref().is_some_and(|o| o.ptr_eq(&opening))
        {
            s.opening = None;
            // It may have been put in another mode since it was put in the one chosen (open).
            s.note_choice(None, None);
        }
        self.changed();
        r
    }

    /// Gasho's MCP server for a start of a session with `tools` (`session`: its id, when it is known).
    fn server(&self, tools: Tools, session: Option<&str>) -> Option<GashoMcp> {
        self.o
            .mcp
            .as_ref()?
            .for_start(tools, self.o.screen_keys.as_deref(), session)
    }

    async fn open(self: &Arc<Self>, id: &str, serial: u64) -> Result<(), String> {
        let permitting = self.permitting(id);
        let _held = permitting.lock().await;
        let (cwd, fresh, chat, tools, late, account, writes_refused) = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            (
                s.info.cwd.clone(),
                s.saved.entries.is_empty(),
                s.saved.profile.is_some(),
                s.saved.tools,
                s.saved.orchestration_late,
                s.saved.account.clone(),
                self.writes_refused(s.saved.subtask.as_ref()),
            )
        };
        if !tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()) {
            return self.failed_to_open(id, serial, format!("会話のフォルダーがありません：{cwd}"));
        }
        // A chat starts again as a chat: with its agent and hook, written into its folder again.
        // Qwen Code is given the rule again each time it starts (it is an argument of its process); agy keeps it.
        let instructions = if chat || self.o.flavor.prompt_in_meta {
            String::new()
        } else {
            (self.o.instructions)(tools)
        };
        let shared = self.o.flavor.shared;
        // The account's shared process (initialized already), or one of the session's own, given the rule.
        let started = if shared {
            self.process(account.as_deref(), chat).await.map(|(starting, caps)| {
                let rpc = starting.rpc();
                (self.relay_of(&rpc), rpc, Some(starting), Some(caps), None)
            })
        } else {
            self.spawn_agent(&cwd, chat, account.as_deref(), &instructions, writes_refused)
                .await
                .map(|(relay, rpc, resolved)| (relay, rpc, None, None, resolved))
        };
        let (relay, rpc, _starting, caps, resolved) = match started {
            Ok(r) => r,
            Err(e) => return self.failed_to_open(id, serial, e),
        };
        let before = self.lock().session(id, serial).and_then(|s| {
            s.saved.relay = RelayKept::named(relay, resolved.clone());
            s.saved.writes_refused = writes_refused;
            s.running_account = resolved;
            s.rpc.replace(rpc.clone())
        });
        // A process of agy the session had (one that did not end) is not left running.
        if let Some(b) = before
            && !Arc::ptr_eq(&b, &rpc)
        {
            if shared {
                self.release(&b);
            } else {
                b.close();
            }
        }
        let opened = async {
            let caps = match caps {
                Some(c) => c,
                None => rpc
                    .request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
                    .await
                    .map_err(|e| refused_at(self.o.flavor, "initialize", &e))?
                    .get("agentCapabilities")
                    .cloned()
                    .unwrap_or(json!({})),
            };
            let resume = offers(&caps, "resume") && !self.o.flavor.load;
            let load = caps.get("loadSession") == Some(&json!(true));
            // A conversation Gasho has nothing of is loaded, so that it shows what was said.
            let method = if resume && !fresh {
                "session/resume"
            } else if load {
                "session/load"
            } else {
                return Err(format!(
                    "この {} は、会話を続けられません。新しいセッションを起動してください。",
                    self.o.flavor.name
                ));
            };
            if method == "session/load"
                && let Some(s) = self.lock().session(id, serial)
            {
                s.replay = Some(Vec::new());
            }
            // The screen tools as a session started now has them (unless it was started without them, or is a chat).
            let tools = if chat { tools } else { tools.again((self.o.mcp_tools)()) };
            let mut params =
                json!({ "sessionId": id, "cwd": cwd, "mcpServers": servers_of(self.server(tools, Some(id)).as_ref()) });
            if late {
                params["_meta"] = json!({ "antigravity": { "systemPrompt": { "append": RULE_TEXT } } });
            }
            // Given again: a process started anew has not kept it.
            if self.o.flavor.system_prompt && !instructions.is_empty() {
                params["systemPrompt"] = system_prompt(&instructions);
            }
            rpc.request(method, params, Some(OPEN_TIMEOUT)).await.map_err(|e| {
                if matches!(e, RpcError::Failed { code: Some(-32000), .. }) {
                    (self.o.logged_out)(account.as_deref());
                }
                refused_at(self.o.flavor, method, &e)
            })
        }
        .await;
        let (appended, model, level, learnt) = {
            let mut inner = self.lock();
            let Inner { sessions, models, .. } = &mut *inner;
            let Some(s) = sessions.get_mut(id).filter(|s| s.serial == serial) else {
                // A shared process ends with the start, if nothing else uses it.
                if !shared {
                    rpc.close();
                }
                return Err(NO_SESSION.into());
            };
            // What was written last is replayed too.
            s.flush();
            let replayed = s.replay.take().unwrap_or_default();
            let mut appended = Vec::new();
            // A load that failed leaves what Gasho kept as it was.
            if opened.is_ok() {
                for e in merge_replayed(&s.saved.entries, s.saved.dropped_said, replayed) {
                    s.keep(e.clone());
                    appended.push(e);
                }
                // The end cursor it gave is at the end of the conversation as merged.
                if std::mem::take(&mut s.end_replayed) {
                    s.saved.end_at = Some(s.saved.dropped + s.saved.entries.len());
                }
            }
            let mut learnt = false;
            if let Ok(o) = &opened {
                let config = o.get("configOptions").unwrap_or(&Value::Null);
                // What agy goes back to is not the session's model: the one kept is set again below.
                s.apply_config(config, false);
                learnt = learn(models, config, false);
                s.hibernated = false;
                s.resume_error = None;
                // Woken: idle from now on, not since it was last used.
                s.touch();
            }
            (appended, s.saved.model.clone(), s.saved.level.clone(), learnt)
        };
        if learnt {
            self.models_learnt();
        }
        if let Err(e) = opened {
            let failed = self.failed_to_open(id, serial, e);
            // A shared process ends with the start, if nothing else uses it.
            if !shared {
                rpc.close();
            }
            return failed;
        }
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        // agy goes back to its default model and thinking level after session/resume as after session/load: the model
        // the session ran on and the level Gasho chose are set again, the model first (also when the session comes back
        // from hibernating, or after a restart).
        let (model_set, level_set) = self.switch(id, serial, model.as_deref(), level.as_deref(), false).await;
        if let Err(e) = model_set {
            log!(
                "could not set the model of {}'s session {id} again {e}",
                self.o.flavor.name
            );
        }
        if let Err(e) = level_set {
            log!(
                "could not set the thinking level of {}'s session {id} again {e}",
                self.o.flavor.name
            );
        }
        // agy opens it again in its default mode.
        let plan = self
            .lock()
            .session(id, serial)
            .filter(|s| s.saved.plan)
            .map(|s| s.plan_category());
        // Whether its mode is Plan now: one that has its Plan apart (codex-acp's) is put in its mode too.
        let mut planning = plan == Some("mode");
        if let Some(category) = plan
            && let Err(e) = self.go_to(category, id, serial, PLAN, false).await
        {
            log!("could not put {}'s session {id} in Plan again {e}", self.o.flavor.name);
            planning = false;
            if let Some(s) = self.lock().session(id, serial) {
                s.saved.plan = false;
                s.saved.before_plan = None;
                s.info.plan = None;
            }
        }
        // Not told again: its start told it when the mode could not be set.
        if !planning && let Err(e) = self.set_mode(id, serial).await {
            log!(
                "could not set the mode of {}'s session {id} again {e}",
                self.o.flavor.name
            );
            // Nor is a subtask gone on with then (see start).
            if self.unkept(id) {
                let failed = self.failed_to_open(id, serial, format!("権限のモードを設定できませんでした：{e}"));
                self.let_go(id, rpc, true).await;
                return failed;
            }
        }
        // What the person chose for its permissions: it does not go on with any other, wider or narrower. In Plan, it
        // is put in that as it leaves it (set_plan).
        let chosen = self
            .lock()
            .session(id, serial)
            .and_then(|s| s.saved.chosen_mode.clone())
            .filter(|_| !planning);
        if let Some(mode) = chosen
            && let Err(e) = self.permit(id, serial, &mode).await
        {
            let why = format!("選ばれている権限（{}）にできませんでした：{e}", aside(&mode));
            let failed = self.failed_to_open(id, serial, why);
            self.let_go(id, rpc, true).await;
            return failed;
        }
        log!("{}'s session {id} runs again", self.o.flavor.name);
        self.save().await;
        self.schedule_sandbox_probe(id, serial);
        Ok(())
    }

    /// The session's agent did not start again: `e`, as a line of the log has it (`util::aside`), and as the person is
    /// shown it from here on.
    fn failed_to_open(&self, id: &str, serial: u64, e: String) -> Result<(), String> {
        log!("could not start {}'s session {id} again {e}", self.o.flavor.name);
        let e = shown(&e);
        if let Some(s) = self.lock().session(id, serial) {
            s.rpc = None;
            s.running_account = None;
            s.saved.relay = None;
            s.hibernated = true;
            s.forget_sandbox_check();
            s.resume_error = Some(e.clone());
        }
        Err(e)
    }

    /// Gives the session, started without them, the orchestration tools: agy takes a conversation's MCP servers only as
    /// it opens the conversation, so it is ended and started again. Why not, with the session as it was, hibernated when
    /// agy does not go on with it even so.
    async fn give_orchestration(self: &Arc<Self>, id: &str, serial: u64) -> Result<(), String> {
        if !self.o.flavor.prompt_in_meta {
            return Err(format!(
                "{} のセッションには、途中から道具を渡せません。",
                self.o.flavor.name
            ));
        }
        // The session's before anything is waited for: an input that comes in meanwhile does not open it once more for
        // them, and can switch them off.
        let waking = {
            let mut inner = self.lock();
            let s = inner.session(id, serial).ok_or(NO_SESSION)?;
            if s.saved.tools.orchestration {
                return Ok(());
            }
            s.saved.tools.orchestration = true;
            s.saved.orchestration_late = true;
            s.opening.is_some()
        };
        let reopen = async {
            // Without them.
            if waking {
                let _ = self.ensure(id).await;
            }
            let rpc = {
                let mut inner = self.lock();
                let s = inner.session(id, serial).ok_or(NO_SESSION)?;
                if s.turn.is_some() || !s.pending.is_empty() || s.sending || s.shell.is_some() {
                    return Err(WORKING.to_string());
                }
                s.hibernated = true;
                s.forget_sandbox_check();
                s.running_account = None;
                s.saved.relay = None;
                s.rpc.take()
            };
            if let Some(rpc) = rpc {
                self.let_go(id, rpc, false).await;
            }
            self.ensure(id).await
        };
        let opened = reopen.await;
        if opened.is_err() {
            if let Some(s) = self.lock().session(id, serial) {
                s.saved.tools.orchestration = false;
                s.saved.orchestration_late = false;
                s.saved.switched = Switched::default();
            }
            // Its `resume_error` says why not, when it does not.
            let _ = self.ensure(id).await;
        }
        opened
    }

    /// `session.wake`, or what waits to be sent: starts the session's agy again, then sends what waits.
    pub fn wake(self: &Arc<Self>, id: &str) {
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            if me.ensure(&id).await.is_ok() {
                me.send_waiting(&id).await;
            }
        });
    }

    // ---- what is said ----

    /// An input: sent at once while agy runs (also while it works: it reads it at its next step), else when it runs
    /// again. `switch`: what to switch to first, only while it does not work (but for switching the orchestration tools
    /// it has, which is Gasho's to say). A model agy does not offer, or a level of agy's the model does not have, is
    /// refused, and nothing is sent; what else could not be switched is told, and the input sent.
    pub async fn input(self: &Arc<Self>, id: &str, input: AgyInput, switch: &AgySwitch) -> CommandResult {
        if input.shell
            && self.o.flavor.shell
            && let Some(command) = input.text.strip_prefix('!')
        {
            return self.run_shell(id, crate::js::trim(command).to_string()).await;
        }
        let (busy, holds, give, plan, serial) = {
            let mut inner = self.lock();
            let Inner { sessions, models, .. } = &mut *inner;
            let Some(s) = sessions.get_mut(id) else {
                return error(NO_SESSION);
            };
            if let Some(e) = switch_problem(self.o.flavor, s, models, switch) {
                return error(e);
            }
            let busy = s.turn.is_some();
            let give = switch.orchestration == Some(true) && !s.saved.tools.orchestration;
            if s.saved.tools.orchestration
                && let Some(on) = switch.orchestration
            {
                s.saved.switched.set(on);
            }
            let plan = switch.plan.filter(|on| *on != s.saved.plan);
            s.saved.queue.push_back(input);
            // What waits (this input too) is sent once the session is switched.
            let holds = !busy && (switch.of_model() || give || plan.is_some());
            if holds {
                s.holding += 1;
            }
            (busy, holds, give, plan, s.serial)
        };
        let mut warning = None;
        let mut left = Left::new();
        if busy {
            if switch.of_model() {
                warning = Some(
                    "作業中はモデルと思考レベルを切り替えられません。今のモデルと思考レベルのまま送りました。"
                        .to_string(),
                );
            }
            if give {
                left.push((SwitchField::Orchestration, not_given(WORKING)));
            }
            if plan.is_some() {
                left.push((SwitchField::Plan, format!("Plan を切り替えられませんでした：{WORKING}")));
            }
        } else if holds {
            if give && let Err(e) = self.give_orchestration(id, serial).await {
                left.push((SwitchField::Orchestration, not_given(&e)));
            }
            if switch.of_model() || plan.is_some() {
                // At once when it runs.
                let _ = self.ensure(id).await;
            }
            if switch.of_model() {
                let level = switch.agent_effort.as_deref().or(switch.effort.as_deref());
                let (model_set, level_set) = self.switch(id, serial, switch.model.as_deref(), level, true).await;
                let why: Vec<String> = [
                    model_set
                        .err()
                        .map(|e| format!("モデルを切り替えられませんでした：{}", shown(&e))),
                    level_set
                        .err()
                        .map(|e| format!("思考レベルを切り替えられませんでした：{}", shown(&e))),
                ]
                .into_iter()
                .flatten()
                .collect();
                warning = (!why.is_empty()).then(|| why.join("\n"));
            }
            if let Some(on) = plan
                && let Err(e) = self.set_plan(id, serial, on).await
            {
                let why = format!("Plan を切り替えられませんでした：{}", shown(&e));
                left.push((SwitchField::Plan, why));
            }
            // The same session only: one removed and opened again under its id meanwhile was not held.
            if let Some(s) = self.lock().session(id, serial) {
                s.holding = s.holding.saturating_sub(1);
            }
        }
        self.save().await;
        self.changed();
        if self.lock().sessions.get(id).is_some_and(Session::connected) {
            self.send_waiting(id).await;
            let r = CommandResult {
                warning,
                ..result(true)
            };
            return without(r, left);
        }
        self.wake(id);
        let r = CommandResult {
            queued: Some(true),
            warning,
            ..result(true)
        };
        without(r, left)
    }

    /// Runs a command typed after "!" (Flavor::shell) in the session's folder, with the person's shell, as Claude Code
    /// runs one: the command and what it printed are shown in the conversation, and sent before the next message. The
    /// agent is not started for it. "止める" ends it.
    async fn run_shell(self: &Arc<Self>, id: &str, command: String) -> CommandResult {
        if command.is_empty() {
            return error("「!」のあとに、走らせるコマンドを書いてください。");
        }
        let (cwd, serial) = {
            let mut inner = self.lock();
            let Some(s) = inner.sessions.get_mut(id) else {
                return error(NO_SESSION);
            };
            if s.turn.is_some() || s.shell.is_some() {
                return error("作業中は「!」のコマンドを走らせられません。終わってから送ってください。");
            }
            (s.info.cwd.clone(), s.serial)
        };
        let env = crate::managed::own_clean_env();
        let shell = env.get("SHELL").filter(|s| !s.is_empty());
        let mut cmd =
            tokio::process::Command::from(gasho_os::process::shell_command(shell.map(String::as_str), &command));
        cmd.current_dir(&cwd)
            .env_clear()
            .envs(env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        // Its own group, ended whole by "止める" (with what it started).
        let child = match gasho_os::process::spawn_group_async(&mut cmd) {
            Ok(c) => c,
            Err(e) => return error(format!("コマンドを走らせられませんでした：{e}")),
        };
        let appended = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else {
                return error(NO_SESSION);
            };
            let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            appended.extend(s.record(
                TranscriptEntryRole::User,
                vec![TranscriptBlock::Text {
                    cards: None,
                    text: format!("<bash-input>{command}</bash-input>"),
                }],
                false,
            ));
            s.shell = Some(child.id().unwrap_or(0));
            s.touch();
            s.status();
            appended
        };
        self.appended(id, appended);
        self.save().await;
        self.changed();
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let out = child.wait_with_output().await;
            let (stdout, stderr, stopped) = match out {
                Ok(o) => (
                    String::from_utf8_lossy(&o.stdout).into_owned(),
                    String::from_utf8_lossy(&o.stderr).into_owned(),
                    gasho_os::process::signal_of(&o.status).is_some(),
                ),
                Err(e) => (String::new(), e.to_string(), false),
            };
            let said = format!(
                "<bash-stdout>{}</bash-stdout><bash-stderr>{}</bash-stderr>",
                clip(&stdout, MAX_SHELL),
                clip(&stderr, MAX_SHELL)
            );
            let appended = {
                let mut inner = me.lock();
                let Some(s) = inner.session(&id, serial) else { return };
                s.shell = None;
                let appended: Vec<TranscriptEntry> = s
                    .record(
                        TranscriptEntryRole::User,
                        vec![TranscriptBlock::Text {
                            cards: None,
                            text: said.clone(),
                        }],
                        stopped,
                    )
                    .into_iter()
                    .collect();
                s.saved
                    .shell_said
                    .push(format!("<bash-input>{command}</bash-input>\n{said}"));
                s.touch();
                s.status();
                appended
            };
            me.appended(&id, appended);
            me.save().await;
            me.changed();
        });
        result(true)
    }

    /// Sends what waits in the session's queue, one after the other.
    async fn send_waiting(self: &Arc<Self>, id: &str) {
        loop {
            let permitting = self.permitting(id);
            let _held = permitting.lock().await;
            if let Err((serial, why)) = self.settle(id).await {
                self.not_sent(id, serial, &why);
                self.save().await;
                continue;
            }
            let (rpc, input, serial, prompt) = {
                let mut inner = self.lock();
                let Some(s) = inner.sessions.get_mut(id) else { return };
                if s.sending || s.holding > 0 || !s.connected() || s.saved.queue.is_empty() {
                    return;
                }
                let Some(input) = s.saved.queue.pop_front() else { return };
                s.sending = true;
                s.prompts += 1;
                (s.rpc.clone().unwrap(), input, s.serial, s.prompts)
            };
            // An input kept over a restart keeps its images' files, not their data.
            let mut input = input;
            if let Err(path) = read_images(&mut input).await {
                self.not_sent(
                    id,
                    serial,
                    &format!("添付の画像を読めなかったため、この発言を送りませんでした：{path}"),
                );
                if let Some(s) = self.lock().session(id, serial) {
                    s.sending = false;
                }
                self.save().await;
                continue;
            }
            let sent = self.send_prompt(id, serial, rpc, input, prompt);
            if let Some(s) = self.lock().session(id, serial) {
                s.sending = false;
            }
            if !sent {
                return;
            }
            self.save().await;
        }
    }

    /// Puts the session, when an input is to be sent to it, in the mode the person chose that is still to be set
    /// (Saved::mode_unsettled). When codex-acp does not take it, the input is taken off the queue: the session's serial,
    /// and why. The next input asks for it again only when it narrows the session.
    async fn settle(&self, id: &str) -> Result<(), (u64, String)> {
        let unsettled = {
            let inner = self.lock();
            inner.sessions.get(id).and_then(|s| {
                let sends = !s.sending && s.holding == 0 && s.connected() && !s.saved.queue.is_empty();
                // Plan changes nothing: it goes to the mode chosen as it leaves it.
                let due = s.saved.mode_unsettled && s.mode().as_deref() != Some(PLAN);
                let mode = s.saved.chosen_mode.clone()?;
                (sends && due).then_some((s.serial, mode))
            })
        };
        let Some((serial, mode)) = unsettled else {
            return Ok(());
        };
        let Err(e) = self.permit(id, serial, &mode).await else {
            return Ok(());
        };
        // One whose process ended meanwhile is given it as it is opened again, and sent what waits then.
        let mut inner = self.lock();
        match inner.session(id, serial).filter(|s| s.connected()) {
            Some(s) => {
                s.saved.queue.pop_front();
                let now = s.permission_mode();
                if narrows(now.as_deref(), &mode) {
                    return Err((serial, format!("{NOT_NARROWED}：{e}")));
                }
                s.saved.chosen_mode = now;
                s.saved.mode_unsettled = false;
                Err((serial, format!("{NOT_GIVEN}：{e}")))
            }
            None => Ok(()),
        }
    }

    /// An input that is not sent: the conversation says why (`why`: as a line of the log has it, `util::aside`).
    fn not_sent(&self, id: &str, serial: u64, why: &str) {
        let appended = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            appended.extend(s.record(
                TranscriptEntryRole::System,
                vec![TranscriptBlock::Text {
                    cards: None,
                    text: shown(why),
                }],
                false,
            ));
            appended
        };
        log!("an input to {}'s session {id} was not sent: {why}", self.o.flavor.name);
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        self.changed();
    }

    /// Sends an input taken from the queue; false (and it goes back to the queue) when agy no longer runs.
    fn send_prompt(self: &Arc<Self>, id: &str, serial: u64, rpc: Arc<AcpRpc>, input: AgyInput, prompt: u64) -> bool {
        let mut blocks = Vec::new();
        let mut shown = Vec::new();
        for image in &input.images {
            blocks.push(json!({ "type": "image", "mimeType": image.mime_type, "data": image.data }));
            shown.push(TranscriptBlock::Image);
        }
        for file in &input.files {
            let name = std::path::Path::new(file)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.clone());
            blocks.push(json!({ "type": "resource_link", "uri": file_uri(file), "name": name }));
        }
        // The text (with the commands run after "!" before it) is added once the input is sure to be sent.
        // The text first, then the files sent, as @path lines (as the screen shows the files of Claude Code's input).
        let mentions: Vec<String> = input
            .images
            .iter()
            .map(|i| format!("@{}", i.path))
            .chain(input.files.iter().map(|f| format!("@{f}")))
            .collect();
        let text = [input.text.clone(), mentions.join("\n")]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        shown.insert(0, TranscriptBlock::Text { cards: None, text });
        // The agent's own commands after "/" are read from the whole of what is sent: nothing is told with one.
        let command = input.text.starts_with('/');
        let (appended, cwd, named, ran, simplify, gassho_mode, due) = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else {
                return false;
            };
            // agy ended since it was taken (on_closed): it waits for agy to run again.
            if !s.rpc_is(&rpc) || !rpc.open() {
                s.saved.queue.push_front(input);
                return false;
            }
            let ran = std::mem::take(&mut s.saved.shell_said);
            let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            let mut said = s.record(TranscriptEntryRole::User, shown, false);
            // Sent while agy works: agy takes it into the turn going on, which goes on until it is answered. It is
            // more of that turn, as a message Claude Code takes in during its work is (queued).
            if s.turn.is_some()
                && let Some(e) = said.as_mut()
            {
                e.queued = Some(true);
                if let Some(kept) = s.saved.entries.last_mut().filter(|k| k.uuid == e.uuid) {
                    kept.queued = Some(true);
                }
            }
            appended.extend(said);
            if let Some(on) = input.simplify {
                s.saved.simplify = on;
                s.info.simplify = on.then_some(true);
            }
            if let Some(on) = input.gassho_mode {
                s.saved.gassho_mode = on;
            }
            s.turn = Some(prompt);
            s.last_said = None;
            s.spent = None;
            s.touch();
            s.status();
            let named = s.saved.auto_name
                && s.saved.name.is_none()
                && name_line(&input.text)
                    .and_then(title_name)
                    .inspect(|n| {
                        s.saved.name = Some(n.clone());
                        s.info.name = Some(n.clone());
                        s.saved.auto_name = false;
                    })
                    .is_some();
            let due = s.saved.switched.due().filter(|_| !command);
            if due.is_some() {
                s.saved.switched.tell = None;
            }
            let (simplify, gassho_mode) = (s.saved.simplify, s.saved.gassho_mode);
            (appended, s.info.cwd.clone(), named, ran, simplify, gassho_mode, due)
        };
        let sent = [ran.join("\n\n"), input.text.clone()]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !sent.is_empty() {
            blocks.push(json!({ "type": "text", "text": sent }));
        }
        // Not shown (it is not in what was recorded above).
        if simplify && !command {
            blocks.push(json!({ "type": "text", "text": note() }));
        }
        if gassho_mode && !command {
            blocks.push(json!({ "type": "text", "text": crate::gassho_mode::note_on() }));
        }
        if let Some(due) = due {
            blocks.push(json!({ "type": "text", "text": note_of("orchestration", &due.text()) }));
        }
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        let summary = clip(&input.text, MAX_SUMMARY);
        (self.o.event)(hook_event(id, &cwd, "UserPromptSubmit", Some(summary), None));
        if named {
            log!("named {}'s session {id} after its first message", self.o.flavor.name);
        }
        self.changed();
        let me = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let params = json!({ "sessionId": id, "prompt": blocks });
            let answer = rpc.request("session/prompt", params, None).await;
            me.turn_ended(&id, serial, prompt, answer).await;
        });
        true
    }

    async fn turn_ended(&self, id: &str, serial: u64, prompt: u64, answer: Result<Value, RpcError>) {
        let mut ended = None;
        let (appended, events) = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            // Answered at once as another prompt was sent while it ran: the turn goes on. The process ended: its end
            // ends the turn (on_closed), unless it has already come; then it ends here, as failed.
            if s.turn != Some(prompt) || (matches!(answer, Err(RpcError::Closed(_))) && s.rpc.is_some()) {
                return;
            }
            let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            let mut events = Vec::new();
            match &answer {
                Ok(a) if str_at(a, "stopReason") == Some("cancelled") => {
                    appended.extend(s.record(
                        TranscriptEntryRole::System,
                        vec![TranscriptBlock::Text {
                            cards: None,
                            text: "割り込まれました".into(),
                        }],
                        true,
                    ));
                    events.push(("Stop", Some("割り込まれました".to_string())));
                }
                Ok(_) => {
                    events.push(("Stop", s.last_said.as_deref().map(|t| clip(t, MAX_SUMMARY))));
                    ended = s.last_said.clone();
                }
                Err(e) => {
                    s.spent = match (self.o.flavor.kind, e) {
                        (AgentKind::Codex, RpcError::Failed { code, .. }) => {
                            (*code == Some(CODEX_ACP_SPENT)).then(Hit::default)
                        }
                        (AgentKind::Qwen, RpcError::Failed { message, data, .. }) => qwen_hit(message, data.as_ref()),
                        _ => None,
                    };
                    let m = message_of(self.o.flavor, e);
                    appended.extend(s.record_error(m.clone()));
                    events.push(("StopFailure", Some(clip(&m, MAX_SUMMARY))));
                }
            }
            s.turn = None;
            // What agy still asks belongs to the turn that ended.
            s.pending.clear();
            // Its calls that never ended are asked about no more; a subagent may still work.
            s.calls.retain(|(from, _), _| !from.is_empty());
            s.touch();
            s.status();
            let cwd = s.info.cwd.clone();
            (
                appended,
                events
                    .into_iter()
                    .map(|(e, m)| hook_event(id, &cwd, e, m, None))
                    .collect::<Vec<_>>(),
            )
        };
        if matches!(answer, Err(RpcError::Failed { code: Some(-32000), .. })) {
            let account = self.lock().sessions.get(id).and_then(|s| s.saved.account.clone());
            (self.o.logged_out)(account.as_deref());
        }
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        for e in events {
            (self.o.event)(e);
        }
        if let Some(reply) = ended.filter(|r| !crate::js::trim(r).is_empty()) {
            (self.o.turn_ended)(id.into(), reply);
        }
        self.save().await;
        self.changed();
    }

    /// Tells the browsers of the entries appended to a session's conversation, and of the turns they began (after
    /// them).
    fn appended(&self, id: &str, mut entries: Vec<TranscriptEntry>) {
        if entries.is_empty() {
            return;
        }
        // Checked without the lock (Cards::placed), and sent in the order they came here: what the agent says, the
        // answers to its prompts and the commands for the shell are on tasks of their own.
        let (placed, in_order) = match self.lock().sessions.get_mut(id) {
            Some(s) => (s.saved.cards.placed(&entries), Some(s.order.place())),
            None => Default::default(),
        };
        placed.attach(&mut entries);
        if let Some(o) = &in_order {
            o.wait();
        }
        let began = if entries.iter().any(|e| e.role == TranscriptEntryRole::User) {
            self.lock()
                .sessions
                .get(id)
                .map(|s| begun_by(&turns_of(&s.whole()), &entries))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        (self.o.append)(id.into(), entries);
        for turn in began {
            (self.o.turn)(id.into(), turn);
        }
        drop(in_order);
    }

    // ---- what agy says ----

    fn on_incoming(&self, rpc: &Arc<AcpRpc>, m: Incoming) {
        let session = match &m {
            Incoming::Notification { params, .. } | Incoming::Request { params, .. } => {
                params.get("sessionId").and_then(Value::as_str).map(String::from)
            }
            Incoming::Closed => None,
        };
        if matches!(m, Incoming::Closed) {
            return self.on_closed(rpc);
        }
        // What codex-acp tells of the account (as_codex): no session's.
        if self.o.flavor.as_codex
            && let Incoming::Notification { method, params } = &m
        {
            let params = Value::Object(params.clone());
            match method.as_str() {
                "quota/status_update" => return self.take_quota(rpc, &params, false),
                "auth/status_update" => return self.take_auth(rpc, &params),
                _ => {}
            }
        }
        let found = {
            let mut inner = self.lock();
            let found = session
                .as_deref()
                .and_then(|id| inner.sessions.get(id))
                .filter(|s| s.rpc_is(rpc))
                .map(|s| (s.info.session_id.clone(), s.serial, None));
            // A subagent's: told as its parent's, whose process it runs in.
            let found = found.or_else(|| {
                let child = session.as_deref()?;
                inner
                    .sessions
                    .values()
                    .find(|s| s.rpc_is(rpc) && s.children.contains_key(child))
                    .map(|s| (s.info.session_id.clone(), s.serial, Some(child.to_string())))
            });
            if found.is_none()
                && let Some(e) = inner
                    .early
                    .iter_mut()
                    .find(|e| e.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc)))
            {
                e.heard.push(m);
                let over = e.heard.len().saturating_sub(MAX_EARLY);
                e.heard.drain(..over);
                return;
            }
            found
        };
        let Some((id, serial, child)) = found else {
            if let Incoming::Request { id, .. } = &m {
                rpc.respond_error(id, -32601, "Method not found");
            }
            return;
        };
        match m {
            Incoming::Notification { method, params } if method == "session/update" => {
                if let Some(update) = params.get("update") {
                    match &child {
                        Some(c) => self.on_child_update(&id, serial, c, update),
                        None => self.on_update(&id, serial, update),
                    }
                }
            }
            Incoming::Request {
                id: rid,
                method,
                params,
            } => self.on_request(rpc, &id, serial, rid, &method, &params),
            _ => {}
        }
    }

    fn on_update(&self, id: &str, serial: u64, update: &Value) {
        let mut appended = Vec::new();
        let mut commands = Vec::new();
        let mut events = Vec::new();
        let mut changed = false;
        let mut learnt = false;
        let mut moved = false;
        let codex = self.o.flavor.as_codex;
        let quiet;
        let chose;
        {
            let mut inner = self.lock();
            let Inner {
                sessions,
                models,
                reads,
                ..
            } = &mut *inner;
            // A session, or a conversation being read (entries_of).
            let Some(s) = sessions
                .get_mut(id)
                .filter(|s| s.serial == serial)
                .or_else(|| reads.get_mut(&serial))
            else {
                return;
            };
            quiet = s.reading;
            let choice = s.choice();
            let text = || update.get("content").and_then(|c| str_at(c, "text")).map(String::from);
            match str_at(update, "sessionUpdate").unwrap_or("") {
                kind @ ("agent_message_chunk" | "user_message_chunk") => {
                    // What the person said is given back only by session/load.
                    if kind == "user_message_chunk" && s.replay.is_none() {
                        return;
                    }
                    let role = if kind == "user_message_chunk" {
                        TranscriptEntryRole::User
                    } else {
                        TranscriptEntryRole::Assistant
                    };
                    let Some(t) = text() else { return };
                    // Another message (another messageId, as a replay tells each) is an entry of its own.
                    let message = str_at(update, "messageId").map(String::from);
                    let another = message.is_some() && s.chunk_id.is_some() && message != s.chunk_id;
                    if s.chunk.as_ref().is_some_and(|(r, _)| *r != role || another) {
                        appended.extend(s.flush());
                    }
                    if s.chunk.is_none() {
                        s.chunk_id = message;
                    }
                    s.chunk.get_or_insert((role, String::new())).1.push_str(&t);
                }
                "tool_call" | "tool_call_update" => 'tool: {
                    let Some(tool) = str_at(update, "toolCallId").map(String::from) else {
                        return;
                    };
                    let status = str_at(update, "status");
                    let ended = matches!(status, Some("completed" | "failed"));
                    if codex {
                        s.keep_call("", update);
                    }
                    // A web search shows once it has ended, with what its updates told so far: its start does not know
                    // yet what it searches for.
                    let searched: Value;
                    let mut update = update;
                    if codex && (s.searching.contains_key(&tool) || crate::codex_acp::is_web_search(update)) {
                        let so_far = s.searching.entry(tool.clone()).or_insert_with(|| json!({}));
                        if let (Some(so_far), Some(told)) = (so_far.as_object_mut(), update.as_object()) {
                            so_far.extend(told.iter().map(|(k, v)| (k.clone(), v.clone())));
                        }
                        if !ended {
                            if !s.told.contains_key(&tool)
                                && let Some((name, _, summary)) = crate::codex_acp::tool_call(so_far)
                            {
                                events.push(tool_event(id, &s.info.cwd, "PreToolUse", &name, &summary));
                                s.told.insert(tool.clone(), (name, summary));
                            }
                            break 'tool;
                        }
                        searched = s.searching.remove(&tool).unwrap_or_default();
                        update = &searched;
                    }
                    if let Some(input) = checked_card(codex, update) {
                        s.saved.cards.called(&tool, Some(&input));
                    }
                    if ended {
                        s.saved.cards.answered(&tool, status == Some("failed"));
                    }
                    let block = if codex {
                        crate::codex_acp::tool_use(update)
                    } else {
                        tool_use(update)
                    };
                    if !s.tools.contains(&tool)
                        && !preparing(update)
                        && let Some(block) = block
                    {
                        appended.extend(s.flush());
                        s.tools.insert(tool.clone());
                        if codex {
                            if !s.told.contains_key(&tool)
                                && let Some((name, input, summary)) = crate::codex_acp::tool_call(update)
                            {
                                if name == "Bash"
                                    && str_at(update, "kind") == Some("execute")
                                    && let Some(c) = str_at(&input, "command")
                                {
                                    commands.push(c.to_string());
                                }
                                events.push(tool_event(id, &s.info.cwd, "PreToolUse", &name, &summary));
                                s.told.insert(tool.clone(), (name, summary));
                            }
                        } else {
                            commands.extend(command_line(update));
                        }
                        appended.extend(s.record(TranscriptEntryRole::Assistant, vec![block], false));
                    }
                    if ended && let Some((name, summary)) = s.told.remove(&tool) {
                        let end = if status == Some("failed") {
                            "PostToolUseFailure"
                        } else {
                            "PostToolUse"
                        };
                        events.push(tool_event(id, &s.info.cwd, end, &name, &summary));
                    }
                    if !ended && str_at(update, "name") == Some("ask_question") && !s.asking.contains(&tool) {
                        s.asking.push(tool.clone());
                    }
                    if ended && s.results.insert(tool.clone()) {
                        appended.extend(s.flush());
                        s.asking.retain(|c| *c != tool);
                        // The end of a call may not name its tool.
                        let named = s.replay.as_ref().unwrap_or(&s.saved.entries);
                        let named = named.iter().rev().flat_map(|e| &e.blocks).find_map(|b| match b {
                            TranscriptBlock::ToolUse { id, name, .. } if id.as_ref() == Some(&tool) => Some(name),
                            _ => None,
                        });
                        let whole = named.is_some_and(|name| is_on_subtasks(name))
                            || update
                                .get("rawInput")
                                .and_then(gasho_tool_in)
                                .is_some_and(|tool| matches!(tool, DELEGATE | COLLECT));
                        let mut content = result_text(update, if whole { MAX_ANSWER_SHOWN } else { MAX_TOOL });
                        if let Some(said) = s.answers.remove(&tool)
                            && content.is_empty()
                        {
                            content = said;
                        }
                        let block = TranscriptBlock::ToolResult {
                            content,
                            is_error: status == Some("failed"),
                            tool_use_id: Some(tool),
                        };
                        appended.extend(s.record(TranscriptEntryRole::User, vec![block], false));
                    }
                }
                "usage_update" => {
                    let count = |k: &str| update.get(k).and_then(Value::as_i64).unwrap_or(0);
                    let (used, size) = (count("used"), count("size"));
                    if size > 0 {
                        s.info.context = Some(ContextWindow {
                            used: Int(used),
                            size: Int(size),
                            percent: (used as f64 / size as f64 * 100.0).round().clamp(0.0, 100.0),
                            at: Int(now_ms()),
                        });
                        changed = true;
                    }
                }
                "session_info_update" => {
                    if let Some(t) = str_at(update, "title").filter(|t| !t.trim().is_empty()) {
                        s.saved.title = Some(t.to_string());
                        s.info.title = Some(t.to_string());
                        // Codex's title is the thread's name, as its app-server's thread/name/updated tells it.
                        if codex {
                            s.saved.name = Some(t.to_string());
                            s.info.name = Some(t.to_string());
                            s.saved.auto_name = false;
                        }
                        changed = true;
                    }
                }
                // The end of the session (after:<turn>): a fork is made there (session-cursors.md). Those before a turn
                // are not used.
                "cursor_update" if codex => {
                    if let Some(c) = str_at(update, "cursorId").filter(|c| c.starts_with("after:")) {
                        s.saved.end_cursor = Some(c.to_string());
                        if s.replay.is_some() {
                            s.end_replayed = true;
                        } else {
                            appended.extend(s.flush());
                            s.saved.end_at = Some(s.saved.dropped + s.saved.entries.len());
                        }
                    }
                }
                "available_commands_update" => s.commands = commands_of(update),
                "compaction_update" if codex && str_at(update, "status") == Some("completed") => {
                    appended.extend(s.mark_compacted());
                }
                "subagent_update" if codex => {
                    let Some(child) = str_at(update, "sessionId").map(String::from) else {
                        return;
                    };
                    let c = s.children.entry(child.clone()).or_default();
                    if let Some(t) = str_at(update, "title").filter(|t| !t.trim().is_empty()) {
                        c.title = Some(t.to_string());
                    }
                    match update.pointer("/state/state").and_then(Value::as_str) {
                        Some("running" | "requires_action") if !c.running => {
                            c.running = true;
                            c.said.clear();
                            c.started_at.get_or_insert_with(now_ms);
                        }
                        Some("idle" | "unknown") if c.running => {
                            let failed = update
                                .pointer("/state/stopReason")
                                .and_then(Value::as_str)
                                .is_some_and(|r| r != "end_turn");
                            let (said, told) = s.end_child(&child, failed);
                            appended.extend(said);
                            events.extend(told);
                        }
                        _ => {}
                    }
                    s.background();
                    changed = true;
                }
                "session_message" if codex => {
                    let said: String = update
                        .get("content")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|b| str_at(b, "text")).collect::<Vec<_>>().join(""))
                        .unwrap_or_default();
                    let from = str_at(update, "senderSessionId").unwrap_or("");
                    let to = str_at(update, "recipientSessionId").unwrap_or("").to_string();
                    if from == id
                        && let Some(c) = s.children.get_mut(&to)
                    {
                        // What it was first asked is what its call shows.
                        if c.prompt.is_none() {
                            c.prompt = Some(said);
                            let (called, told) = s.call_child(&to);
                            appended.extend(called);
                            events.extend(told);
                            s.background();
                            changed = true;
                        }
                    } else if let Some(c) = s.children.get_mut(from)
                        && !said.trim().is_empty()
                    {
                        c.said = said;
                    }
                }
                "config_option_update" => {
                    let config = update.get("configOptions").unwrap_or(&Value::Null);
                    let fresh = without_levels(&s.config);
                    let before = s.mode();
                    s.apply_config(config, true);
                    moved = s.mode() != before;
                    if moved {
                        s.forget_sandbox_check();
                    }
                    learnt = learn(models, config, fresh);
                    changed = true;
                }
                "current_mode_update" => {
                    let Some(mode) = str_at(update, "currentModeId") else {
                        return;
                    };
                    let before = s.mode();
                    s.set_mode_told(mode);
                    moved = s.mode() != before;
                    if moved {
                        s.forget_sandbox_check();
                    }
                    s.note_modes(before);
                    changed = true;
                }
                _ => {}
            }
            chose = s.choice() != choice;
        }
        // A conversation being read is told to no one.
        if quiet {
            return;
        }
        // At once: what it is opened again in is read from the file after an exit.
        if chose && let Some(me) = self.me.upgrade() {
            tokio::spawn(async move { me.save().await });
        }
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        for c in commands {
            (self.o.command)(id, &c);
        }
        for e in events {
            (self.o.event)(e);
        }
        if learnt {
            self.models_learnt();
        }
        if moved {
            self.schedule_sandbox_probe(id, serial);
        }
        if changed {
            self.changed();
        }
    }

    /// What a subagent of the session `id` says (as_codex): what it writes is kept for its result, and its tools are
    /// told as the session's, as a session of Codex tells its subagents' (codex_sessions.rs).
    fn on_child_update(&self, id: &str, serial: u64, child: &str, update: &Value) {
        let mut events = Vec::new();
        {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            let cwd = s.info.cwd.clone();
            if matches!(str_at(update, "sessionUpdate"), Some("tool_call" | "tool_call_update"))
                && s.children.contains_key(child)
            {
                s.keep_call(child, update);
            }
            let Some(c) = s.children.get_mut(child) else { return };
            match str_at(update, "sessionUpdate").unwrap_or("") {
                "agent_message_chunk" => {
                    if let Some(t) = update.get("content").and_then(|c| str_at(c, "text")) {
                        c.said.push_str(t);
                    }
                }
                "tool_call" | "tool_call_update" => {
                    let Some(tool) = str_at(update, "toolCallId").map(String::from) else {
                        return;
                    };
                    if !c.told.contains_key(&tool)
                        && let Some((name, _, summary)) = crate::codex_acp::tool_call(update)
                    {
                        events.push(tool_event(id, &cwd, "PreToolUse", &name, &summary));
                        c.told.insert(tool.clone(), (name, summary));
                    }
                    let status = str_at(update, "status");
                    if matches!(status, Some("completed" | "failed"))
                        && c.ended.insert(tool.clone())
                        && let Some((name, summary)) = c.told.get(&tool)
                    {
                        let end = if status == Some("failed") {
                            "PostToolUseFailure"
                        } else {
                            "PostToolUse"
                        };
                        events.push(tool_event(id, &cwd, end, name, summary));
                    }
                }
                _ => {}
            }
        }
        for e in events {
            (self.o.event)(e);
        }
    }

    /// An update told to the session `id` as the agent sends it.
    #[cfg(test)]
    pub fn on_test_update(&self, id: &str, update: Value) {
        let serial = self.lock().sessions.get(id).map(|s| s.serial).expect("a session");
        self.on_update(id, serial, &update);
    }

    /// Nothing is written to the file while this is held.
    #[cfg(test)]
    pub async fn no_test_saves(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.saving.lock().await
    }

    /// Whether the permissions of the session `id` are held (Session::permitting).
    #[cfg(test)]
    pub fn test_permitting(&self, id: &str) -> bool {
        self.permitting(id).try_lock().is_err()
    }

    fn on_request(
        &self,
        rpc: &Arc<AcpRpc>,
        id: &str,
        serial: u64,
        rid: Value,
        method: &str,
        params: &Map<String, Value>,
    ) {
        // Gasho's own tools are not asked for here, for a flavor whose permissions tell them (mcp_server_in):
        // gasho-daemon asks the person about the screen and the browser tools itself (senju.rs, browser/leave.rs), the
        // orchestration tools let a subtask do no more than the session, and the others change nothing. Codex's sessions
        // without the orchestration tools still ask the person.
        if let Some(server_in) = self.o.flavor.mcp_server_in
            && method == "session/request_permission"
            && (self.o.flavor.kind != AgentKind::Codex || self.orchestration(id).is_some())
            && let Some(option) = gasho_tool_allowed(server_in, params)
        {
            rpc.respond(
                &rid,
                json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            );
            return;
        }
        // What was told of the call before: the session's own, or its subagent's.
        let earlier = params
            .get("toolCall")
            .and_then(|t| str_at(t, "toolCallId"))
            .and_then(|call| {
                let from = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|from| *from != id)
                    .unwrap_or("");
                let inner = self.lock();
                let s = inner.sessions.get(id).filter(|s| s.serial == serial)?;
                s.calls.get(&(from.to_string(), call.to_string())).cloned()
            });
        let asked = match method {
            "session/request_permission" => permission_of(self.o.flavor, params, earlier.as_ref()),
            "elicitation/create" => question_of(params),
            _ => {
                rpc.respond_error(&rid, -32601, "Method not found");
                return;
            }
        };
        let Some((info, ask)) = asked else {
            rpc.respond_error(&rid, -32602, "Invalid params");
            return;
        };
        let (appended, cwd, tool) = {
            let mut inner = self.lock();
            let Some(s) = inner.session(id, serial) else { return };
            let appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
            let tool = info.tool_name.clone();
            // The call it asks for: by its id, or else the one ask_question running not asked for yet.
            let call = match &ask {
                Ask::Permission { .. } => None,
                Ask::Question(_) => str_at(&Value::Object(params.clone()), "toolCallId")
                    .map(String::from)
                    .or_else(|| {
                        s.asking
                            .iter()
                            .rev()
                            .find(|c| {
                                !s.answers.contains_key(*c)
                                    && !s.pending.values().any(|p| p.tool.as_deref() == Some(c.as_str()))
                            })
                            .cloned()
                    }),
            };
            s.pending.insert(
                info.id.clone(),
                Pending {
                    id: rid,
                    info,
                    ask,
                    tool: call,
                    questions: questions_in(params),
                },
            );
            s.touch();
            s.status();
            (appended, s.info.cwd.clone(), tool)
        };
        if !appended.is_empty() {
            self.appended(id, appended);
        }
        (self.o.event)(hook_event(id, &cwd, "Notification", Some(tool.clone()), Some(tool)));
        self.changed();
    }

    /// The process ended: what was under way ends with it; the next input starts it again.
    fn on_closed(&self, rpc: &Arc<AcpRpc>) {
        // Detached from its relay as gasho-daemon ends: the relay goes on.
        if self.exiting.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let ended: Vec<_> = {
            let mut inner = self.lock();
            inner.forget_early(rpc);
            inner.procs.retain(|_, p| !Arc::ptr_eq(&p.rpc, rpc));
            // A shared process ran every session of its account.
            inner
                .sessions
                .values_mut()
                .filter(|s| s.rpc_is(rpc))
                .map(|s| {
                    s.rpc = None;
                    s.running_account = None;
                    s.saved.relay = None;
                    for c in s.children.values_mut() {
                        c.running = false;
                    }
                    s.background();
                    s.hibernated = true;
                    s.forget_sandbox_check();
                    s.pending.clear();
                    s.calls.clear();
                    let mut appended: Vec<TranscriptEntry> = s.flush().into_iter().collect();
                    let working = s.turn.take().is_some();
                    if working {
                        appended.extend(s.record_error(self.o.flavor.disconnected()));
                    }
                    s.status();
                    let event = working.then(|| {
                        hook_event(
                            &s.info.session_id,
                            &s.info.cwd,
                            "StopFailure",
                            Some(self.o.flavor.disconnected()),
                            None,
                        )
                    });
                    (s.info.session_id.clone(), appended, event)
                })
                .collect()
        };
        if ended.is_empty() {
            return;
        }
        for (id, appended, event) in ended {
            log!("{}'s process of the session {id} ended", self.o.flavor.name);
            if !appended.is_empty() {
                self.appended(&id, appended);
            }
            if let Some(e) = event {
                (self.o.event)(e);
            }
        }
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(async move { me.save().await });
        }
        self.changed();
    }

    // ---- what the person does ----

    /// Answers a request of agy; returns why it cannot be answered.
    pub fn answer(
        &self,
        id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<&[QuestionAnswer]>,
    ) -> Option<String> {
        {
            let mut inner = self.lock();
            let Some(s) = inner.sessions.get_mut(id) else {
                return Some(ANSWERED.into());
            };
            let Some(p) = s.pending.get(permission_id) else {
                return Some(ANSWERED.into());
            };
            let Some(rpc) = s.rpc.clone().filter(|r| r.open()) else {
                return Some(self.o.flavor.disconnected());
            };
            let reply = match reply_of(&p.ask, decision, answers) {
                Ok(r) => r,
                Err(e) if e == NO_ALWAYS => return Some(self.o.flavor.no_always()),
                Err(e) => return Some(e),
            };
            rpc.respond(&p.id, reply);
            if let Some(call) = p.tool.clone() {
                let said = answer_text(&p.info, decision, answers);
                s.answers.insert(call, said);
            }
            s.pending.shift_remove(permission_id);
            s.touch();
            s.status();
        }
        self.changed();
        None
    }

    /// Stops the turn (session/cancel); what agy asks meanwhile is answered as cancelled.
    pub async fn interrupt(&self, id: &str) -> CommandResult {
        {
            let mut inner = self.lock();
            let Some(s) = inner.sessions.get_mut(id) else {
                return error(NO_SESSION);
            };
            // A command after "!": its process group is ended (the agent runs nothing meanwhile).
            if let Some(group) = s.shell {
                kill_group(group);
                drop(inner);
                self.changed();
                return result(true);
            }
            let Some(rpc) = s.rpc.clone().filter(|r| r.open() && s.turn.is_some()) else {
                return error(NOT_WORKING);
            };
            rpc.notify("session/cancel", json!({ "sessionId": id }));
            for (_, p) in s.pending.drain(..) {
                rpc.respond(&p.id, cancelled(&p.ask));
                if let Some(call) = p.tool {
                    s.answers.insert(call, NOT_ANSWERED.into());
                }
            }
            s.status();
        }
        self.changed();
        result(true)
    }

    /// Renames the session in Gasho: ACP has no name for a conversation (agy's title stays as it gives it).
    pub async fn rename(&self, id: &str, name: &str) -> CommandResult {
        {
            let mut inner = self.lock();
            let Some(s) = inner.sessions.get_mut(id) else {
                return error(NO_SESSION);
            };
            s.saved.name = Some(name.into());
            s.saved.auto_name = false;
            s.info.name = Some(name.into());
        }
        self.save().await;
        self.changed();
        if self.o.flavor.as_codex {
            self.set_title(id, name).await;
        }
        result(true)
    }

    /// Names a conversation of Codex in Codex too (session/set_title, codex-acp's docs/session-title.md), so that its
    /// past conversations have the name: over the session's process, else over its account's (a saved session is
    /// renamed without being loaded). One that cannot be is left named in Gasho only.
    async fn set_title(&self, id: &str, name: &str) {
        let Some((rpc, account)) = self
            .lock()
            .sessions
            .get(id)
            .map(|s| (s.rpc.clone().filter(|r| r.open()), s.saved.account.clone()))
        else {
            return;
        };
        let params = json!({ "sessionId": id, "title": name });
        let set = match rpc {
            Some(rpc) => rpc.request("session/set_title", params, Some(REQUEST_TIMEOUT)).await,
            // The account's process for sessions: a chat's conversation is in the same CODEX_HOME.
            None => match self.process(account.as_deref(), false).await {
                Ok((starting, _)) => {
                    starting
                        .rpc()
                        .request("session/set_title", params, Some(REQUEST_TIMEOUT))
                        .await
                }
                Err(e) => {
                    log!("could not name {}'s session {id} in it {e}", self.o.flavor.name);
                    return;
                }
            },
        };
        match set {
            // Listed again with the name.
            Ok(_) => self.lock().listed.clear(),
            Err(e) => log!(
                "could not name {}'s session {id} in it {e}",
                self.o.flavor.name,
                e = e.logged()
            ),
        }
    }

    /// Removes the session from Gasho: closes its conversation (session/close) and ends its agy. agy has no way to
    /// delete a conversation (session/delete): it stays with agy, among the folder's past conversations.
    pub async fn remove(&self, id: &str) -> CommandResult {
        let Some(s) = self.lock().sessions.shift_remove(id) else {
            return error(NO_SESSION);
        };
        if let Some(group) = s.shell {
            kill_group(group);
        }
        if let Some(rpc) = s.rpc.filter(|r| r.open()) {
            for p in s.pending.values() {
                rpc.respond(&p.id, cancelled(&p.ask));
            }
            self.let_go(id, rpc, true).await;
        }
        self.save().await;
        (self.o.event)(hook_event(id, &s.info.cwd, "SessionEnd", Some("removed".into()), None));
        self.changed();
        result(true)
    }

    /// What can be typed after "/": the commands agy listed for the session.
    pub fn skills(&self, id: &str) -> CommandResult {
        match self.lock().sessions.get(id) {
            Some(s) => CommandResult {
                skills: Some(s.commands.clone()),
                ..result(true)
            },
            None => error(NO_SESSION),
        }
    }

    /// The turns of a session's conversation (session-paging), oldest first: by the entries kept, as `page` counts them.
    pub fn turns(&self, id: &str) -> Option<Vec<TranscriptTurn>> {
        Some(turns_of(&self.lock().sessions.get(id)?.whole()))
    }

    /// The inputs waiting for a session, the next one first, as the screen lists them (SessionInfo.queuedInputs): those
    /// a request asked for. The first of them begins a turn of its own unless agy is working; the rest go into the turn
    /// it begins, as they are sent while agy works.
    fn waiting_of(s: &Session) -> Vec<WaitingInput> {
        s.saved
            .queue
            .iter()
            .enumerate()
            .filter_map(|(i, q)| {
                let files = q
                    .images
                    .iter()
                    .map(|i| i.path.as_str())
                    .chain(q.files.iter().map(String::as_str))
                    .map(crate::launch::attachment_name)
                    .collect::<Vec<_>>();
                Some(WaitingInput {
                    id: q.id.clone()?,
                    text: crate::turns::head(crate::js::trim(&q.text), crate::launch::WAITING_TEXT),
                    files: (!files.is_empty()).then_some(files),
                    next: i == 0 && s.turn.is_none(),
                })
            })
            .collect()
    }

    /// Takes an input waiting off a session's queue (session.cancelInput); false when it is not waiting there (it has
    /// been sent).
    pub async fn cancel_input(&self, id: &str, input_id: &str) -> bool {
        let taken = {
            let mut inner = self.lock();
            let Some(s) = inner.sessions.get_mut(id) else {
                return false;
            };
            let at = s.saved.queue.iter().position(|q| q.id.as_deref() == Some(input_id));
            at.and_then(|i| s.saved.queue.remove(i)).is_some()
        };
        if taken {
            self.save().await;
            self.changed();
        }
        taken
    }

    /// A page of a session's conversation: its entries, where it starts, how many there are, and why it could not be
    /// read.
    pub fn page(&self, id: &str, before: Option<i64>, limit: i64) -> (Vec<TranscriptEntry>, i64, i64, Option<String>) {
        let inner = self.lock();
        let Some(s) = inner.sessions.get(id) else {
            return (Vec::new(), 0, 0, Some("session not found".into()));
        };
        let entries = s.whole();
        let total = entries.len() as i64;
        let end = before.unwrap_or(total).clamp(0, total);
        let start = (end - limit.max(0)).max(0);
        let mut page = entries[start as usize..end as usize].to_vec();
        let placed = s.saved.cards.placed(&page);
        drop(entries);
        drop(inner);
        placed.attach(&mut page);
        (page, start, total, None)
    }

    /// A page of a session's conversation as `page` gives it, once what Gasho let go of has been read from the agent
    /// (_session/read, codex-acp's: 4rtofl/Gasho.Daemon#347), so that its older pages have the turns before as Codex's
    /// app-server's do. Read once; one that cannot be read leaves the pages to what Gasho kept.
    pub async fn read_page(
        self: &Arc<Self>,
        id: &str,
        before: Option<i64>,
        limit: i64,
    ) -> (Vec<TranscriptEntry>, i64, i64, Option<String>) {
        self.read_older(id).await;
        self.page(id, before, limit)
    }

    /// Whether a page of the session waits for what Gasho let go of to be read from the agent first (read_page): a
    /// session of Codex that let go of some, not read yet.
    pub fn reads_older(&self, id: &str) -> bool {
        self.o.flavor.as_codex
            && self
                .lock()
                .sessions
                .get(id)
                .is_some_and(|s| s.saved.dropped > 0 && s.older.is_none())
    }

    async fn read_older(self: &Arc<Self>, id: &str) {
        if !self.reads_older(id) {
            return;
        }
        let all = match self.read_conversation(id).await {
            Ok(a) => a,
            Err(e) => {
                log!(
                    "could not read the older part of {}'s session {id} {e}",
                    self.o.flavor.name,
                    e = aside(&e)
                );
                return;
            }
        };
        let mut inner = self.lock();
        let Some(s) = inner.sessions.get_mut(id).filter(|s| s.older.is_none()) else {
            return;
        };
        // What comes before the first message Gasho kept, under ids of its own place (a turn's title is kept by them).
        let mut seen = 0;
        let cut = all
            .iter()
            .position(|e| {
                if said_by_person(e) {
                    seen += 1;
                }
                seen > s.saved.dropped_said
            })
            .unwrap_or(all.len());
        let older = all
            .into_iter()
            .take(cut)
            .enumerate()
            .map(|(i, e)| TranscriptEntry {
                uuid: format!("{id}:{i}"),
                ..e
            })
            .collect();
        s.older = Some(older);
    }

    /// Reads a conversation of the agent's as entries, without opening it (codex-acp's _session/read, its
    /// docs/session-read.md): in a process of its own, as codex-acp refuses to read a session open on the connection,
    /// with the session's account (else the default). For the older pages (read_page), and for a conversation to be read
    /// again (4rtofl/Gasho.Daemon#350).
    pub async fn read_conversation(self: &Arc<Self>, id: &str) -> Result<Vec<TranscriptEntry>, String> {
        let (cwd, account) = match self.lock().sessions.get(id) {
            Some(s) => (Some(s.info.cwd.clone()), s.saved.account.clone()),
            None => (None, None),
        };
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let handler: Handler = {
            let (heard, id) = (heard.clone(), id.to_string());
            Arc::new(move |_: &Arc<AcpRpc>, m: Incoming| {
                if let Incoming::Notification { method, params } = m
                    && method == "session/update"
                    && params.get("sessionId").and_then(Value::as_str) == Some(id.as_str())
                    && let Some(u) = params.get("update")
                {
                    heard.lock().unwrap().push(u.clone());
                }
            })
        };
        let dir = cwd
            .as_deref()
            .filter(|c| std::path::Path::new(c).is_dir())
            .unwrap_or(gasho_os::fs::root());
        let rpc = (self.o.start)(dir, false, account.as_deref(), "", false, handler)?;
        let _closing = CloseOnDrop::new(&rpc);
        let read = async {
            rpc.request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
                .await?;
            let mut params = json!({ "sessionId": id });
            if let Some(c) = &cwd {
                params["cwd"] = json!(c);
            }
            rpc.request("_session/read", params, Some(OPEN_TIMEOUT)).await
        }
        .await;
        read.map_err(|e| message_of(self.o.flavor, &e))?;
        let updates = std::mem::take(&mut *heard.lock().unwrap());
        Ok(self.entries_of(id, cwd.unwrap_or_default(), &updates))
    }

    /// The entries the updates of a conversation make, as a session's would be recorded (on_update), told to no one.
    fn entries_of(&self, id: &str, cwd: String, updates: &[Value]) -> Vec<TranscriptEntry> {
        let serial = {
            let mut inner = self.lock();
            inner.serial += 1;
            let serial = inner.serial;
            let saved = Saved {
                session_id: id.into(),
                cwd,
                ..Saved::default()
            };
            let mut s = Session::new(serial, saved, self.o.flavor.kind);
            s.reading = true;
            s.replay = Some(Vec::new());
            inner.reads.insert(serial, s);
            serial
        };
        for u in updates {
            self.on_update(id, serial, u);
        }
        let mut inner = self.lock();
        let Some(mut s) = inner.reads.remove(&serial) else {
            return Vec::new();
        };
        s.flush();
        if let Some(own) = inner.sessions.get_mut(id) {
            own.saved.cards.add_older(std::mem::take(&mut s.saved.cards));
        }
        s.replay.take().unwrap_or_default()
    }

    pub async fn refresh_details(&self) {
        let ids: Vec<(String, u64)> = self
            .lock()
            .sessions
            .values()
            .map(|s| (s.info.session_id.clone(), s.serial))
            .collect();
        let mut changed = false;
        for (id, serial) in ids {
            changed |= self.describe(&id, serial).await;
        }
        if changed {
            self.changed();
        }
    }

    async fn describe(&self, id: &str, serial: u64) -> bool {
        let Some(cwd) = self.lock().session(id, serial).map(|s| s.info.cwd.clone()) else {
            return false;
        };
        let Some(folder) = (self.o.describe)(cwd).await else {
            return false;
        };
        let mut inner = self.lock();
        let Some(s) = inner.session(id, serial) else {
            return false;
        };
        let before = serde_json::to_string(&s.info).ok();
        s.info.github = folder.github;
        s.info.repos = folder.repos;
        s.info.worktree = folder.worktree;
        s.info.git_branch = folder.git_branch;
        serde_json::to_string(&s.info).ok() != before
    }

    /// Ends the agy of the sessions nobody used for `after_ms`, with nothing under way. Their conversations stay; an
    /// input starts agy again.
    pub async fn hibernate_idle(&self, after_ms: i64) {
        let now = now_ms();
        let ended: Vec<(String, Arc<AcpRpc>)> = {
            let mut inner = self.lock();
            inner
                .sessions
                .values_mut()
                .filter(|s| {
                    s.connected()
                        && s.turn.is_none()
                        && s.pending.is_empty()
                        && s.saved.queue.is_empty()
                        && !s.sending
                        && s.shell.is_none()
                        && now - s.info.last_activity_at.map_or(0, |a| a.0).max(s.saved.launched_at) >= after_ms
                })
                .filter_map(|s| {
                    s.hibernated = true;
                    s.forget_sandbox_check();
                    s.running_account = None;
                    s.saved.relay = None;
                    s.rpc.take().map(|r| (s.info.session_id.clone(), r))
                })
                .collect()
        };
        if ended.is_empty() {
            return;
        }
        for (id, rpc) in ended {
            self.let_go(&id, rpc, false).await;
            log!("hibernated {}'s session {id}", self.o.flavor.name);
        }
        self.changed();
    }

    // ---- past conversations ----

    /// The conversations agy keeps for `folder` (and the folders inside it) that no session here has open, as agy
    /// lists them (session/list, in a process of agy started for it). A listing is used again for LIST_FRESH_MS.
    pub async fn history(&self, folder: &str, subfolders: bool) -> Vec<PastConversation> {
        self.history_as(folder, subfolders, None).await
    }

    /// The conversations of `folder` as `history` lists them, with the account `account` (a shared process's: Codex's
    /// account, whose sessions' process lists them). Codex's (as_codex) are asked for by the folder (session/list's
    /// cwd) unless those inside it are wanted too, and are titled as its app-server's threads are (history.rs's
    /// codex_conversation): the name, else the first message, as one line (4rtofl/Gasho.Daemon#347).
    pub async fn history_as(&self, folder: &str, subfolders: bool, account: Option<&str>) -> Vec<PastConversation> {
        let codex = self.o.flavor.as_codex;
        let cwd = (codex && !subfolders).then_some(folder);
        let key = match cwd {
            Some(_) => format!("{folder}\n="),
            None => folder.to_string(),
        };
        let listed = {
            let inner = self.lock();
            inner
                .listed
                .get(&key)
                .filter(|(at, _)| now_ms() - at < LIST_FRESH_MS)
                .map(|(_, l)| l.clone())
        };
        let listed = match listed {
            Some(l) => l,
            None => match self.list(folder, cwd, account).await {
                Ok(l) => {
                    self.lock().listed.insert(key, (now_ms(), l.clone()));
                    l
                }
                Err(e) => {
                    log!("could not list {}'s conversations {e}", self.o.flavor.name);
                    return Vec::new();
                }
            },
        };
        let open: HashSet<String> = self.lock().sessions.keys().cloned().collect();
        listed
            .iter()
            .filter_map(|c| {
                let id = str_at(c, "sessionId")?;
                let cwd = str_at(c, "cwd")?;
                if open.contains(id) || !crate::history::in_folder(cwd, folder, subfolders) {
                    return None;
                }
                let title = if codex {
                    str_at(c, "title").and_then(crate::history::one_line)
                } else {
                    str_at(c, "title").map(|t| clip(t, 80))
                };
                Some(PastConversation {
                    agent: Some(self.o.flavor.kind),
                    cwd: cwd.into(),
                    last_activity_at: Int(str_at(c, "updatedAt").and_then(ms_of_iso).unwrap_or(0)),
                    session_id: id.into(),
                    title,
                })
            })
            .collect()
    }

    /// The conversations the agent lists (session/list), of the folder `cwd` when it is given, else of every folder.
    /// A shared process's agent (Flavor::shared) lists them in the process of `account`'s sessions; else in a process
    /// started in `folder` for it, with the default account.
    async fn list(&self, folder: &str, cwd: Option<&str>, account: Option<&str>) -> Result<Vec<Value>, String> {
        let mut starting = None;
        let mut closing = None;
        let rpc = if self.o.flavor.shared {
            let (s, _) = self.process(account, false).await?;
            let rpc = s.rpc();
            starting = Some(s);
            rpc
        } else {
            let dir = if std::path::Path::new(folder).is_dir() {
                folder
            } else {
                gasho_os::fs::root()
            };
            // Only listed, with the default account: no conversation goes on in it.
            let rpc = (self.o.start)(dir, false, None, "", false, Arc::new(|_: &Arc<AcpRpc>, _| {}))?;
            // Closed also when the listing is given up on (its future dropped by a timeout).
            closing = Some(CloseOnDrop::new(&rpc));
            rpc
        };
        let _held = (starting, closing);
        let shared = self.o.flavor.shared;
        let listed = async {
            if !shared {
                rpc.request("initialize", hello(self.o.flavor, &self.o.version), Some(OPEN_TIMEOUT))
                    .await?;
            }
            let mut all = Vec::new();
            let mut cursor: Option<String> = None;
            // A few pages at most.
            for _ in 0..5 {
                let mut params = match &cursor {
                    Some(c) => json!({ "cursor": c }),
                    None => json!({}),
                };
                if let Some(c) = cwd {
                    params["cwd"] = json!(c);
                }
                let page = rpc.request("session/list", params, Some(REQUEST_TIMEOUT)).await?;
                all.extend(
                    page.get("sessions")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                );
                cursor = str_at(&page, "nextCursor").map(String::from);
                if cursor.is_none() {
                    break;
                }
            }
            Ok::<_, RpcError>(all)
        }
        .await;
        listed.map_err(|e| e.logged_as(message_of(self.o.flavor, &e)))
    }

    /// Opens a past conversation of agy again (one of `history`'s) as a session: loads it, with what was said. One of a
    /// folder `chat_folder` says is a chat's (chat::ChatFolders) is opened again as a chat.
    /// `account`: the account of Antigravity it runs with, kept (None: the default, not kept).
    pub async fn reopen(
        self: &Arc<Self>,
        id: &str,
        chat_folder: &(dyn Fn(&str) -> bool + Sync),
        account: Option<String>,
    ) -> Result<String, String> {
        if self.has(id) {
            self.wake(id);
            return Ok(id.into());
        }
        let found = self
            .lock()
            .listed
            .values()
            .find_map(|(_, l)| l.iter().find(|c| str_at(c, "sessionId") == Some(id)).cloned());
        // Codex's: one the last listings do not have is looked for among all of its threads (the screen may ask for one
        // listed by Codex's app-server, or before a restart).
        let found = match found {
            Some(f) => Some(f),
            None if self.o.flavor.as_codex => self
                .list(gasho_os::fs::root(), None, account.as_deref())
                .await
                .ok()
                .and_then(|l| l.into_iter().find(|c| str_at(c, "sessionId") == Some(id))),
            None => None,
        };
        let Some(found) = found else {
            return Err(crate::history::NO_RECORD.into());
        };
        let cwd = str_at(&found, "cwd").unwrap_or("").to_string();
        let title = str_at(&found, "title").map(String::from);
        // A conversation of a chat's folder comes back as a chat, never with every tool.
        let chat = !cwd.is_empty() && chat_folder(&cwd);
        let now = now_ms();
        let saved = Saved {
            session_id: id.into(),
            profile: chat.then(|| crate::chat::word_of(&SessionProfile::Chat).to_string()),
            cwd,
            name: title.as_deref().and_then(title_name),
            title: title.clone(),
            auto_name: title.is_none(),
            launched_at: now,
            last_activity_at: now,
            account,
            ..Saved::default()
        };
        let serial = {
            let mut inner = self.lock();
            inner.serial += 1;
            let serial = inner.serial;
            inner
                .sessions
                .insert(id.into(), Session::new(serial, saved, self.o.flavor.kind));
            serial
        };
        if let Err(e) = self.ensure(id).await {
            if self.lock().session(id, serial).is_some() {
                self.lock().sessions.shift_remove(id);
            }
            self.changed();
            return Err(e);
        }
        self.describe(id, serial).await;
        self.save().await;
        self.changed();
        Ok(id.into())
    }

    /// The account a session runs with (as kept: None for the default when it is not).
    pub fn account_of(&self, id: &str) -> Option<String> {
        self.lock().sessions.get(id)?.saved.account.clone()
    }

    /// Forks a session of Codex (as_codex) as a new one named `name` (session/fork, codex-acp's): at the end of its last
    /// turn that ended (its end cursor, session-cursors.md), as Codex cuts whole turns. The copy starts with what Gasho
    /// kept of the conversation up to there, and goes on in the process of `account` (else the session's), in its
    /// folder, with its rule, its tools and its model; the session itself goes on as it was.
    pub async fn fork(self: &Arc<Self>, id: &str, name: &str, account: Option<String>) -> Result<String, String> {
        // Until the copy has the permissions of the session: they are not changed meanwhile.
        let permitting = self.permitting(id);
        let unchanged = permitting.lock().await;
        let (
            cwd,
            chat,
            tools,
            switched,
            subtask,
            gassho_mode,
            own,
            cursor,
            entries,
            cards,
            dropped,
            dropped_said,
            model,
            level,
            profile,
            chosen_mode,
        ) = {
            let inner = self.lock();
            let s = inner.sessions.get(id).ok_or(NO_SESSION)?;
            // While a turn runs, up to the end of the last one that ended; else all of it.
            let working = s.turn.is_some() || s.sending;
            let upto = match (working, s.saved.end_at) {
                (true, Some(at)) => at.saturating_sub(s.saved.dropped).min(s.saved.entries.len()),
                (true, None) => s.saved.entries.iter().rposition(said_by_person).unwrap_or(0),
                (false, _) => s.saved.entries.len(),
            };
            (
                s.info.cwd.clone(),
                s.saved.profile.is_some(),
                s.saved.tools,
                s.saved.switched,
                s.saved.subtask.clone(),
                s.saved.gassho_mode,
                s.saved.account.clone(),
                s.saved.end_cursor.clone(),
                s.saved.entries[..upto].to_vec(),
                s.saved.cards.clone(),
                s.saved.dropped,
                s.saved.dropped_said,
                s.saved.model.clone(),
                s.saved.level.clone(),
                s.saved.profile.clone(),
                s.saved.chosen_mode.clone(),
            )
        };
        let account = account.or(own);
        // A chat's copy goes on as a chat, in the process of chats.
        let (starting, caps) = self.process(account.as_deref(), chat).await?;
        let rpc = starting.rpc();
        if !offers(&caps, "fork") {
            return Err(format!("この {} は、会話をフォークできません。", self.o.flavor.name));
        }
        // A copy of a chat is a chat too, without the rule; the screen tools as a session started now has them.
        let tools = if chat { tools } else { tools.again((self.o.mcp_tools)()) };
        let mcp = self.server(tools, None);
        let tools = mcp.as_ref().map_or_else(Tools::default, |m| m.tools);
        let instructions = if chat {
            String::new()
        } else {
            (self.o.instructions)(tools)
        };
        let mut params = json!({ "sessionId": id, "cwd": cwd, "mcpServers": servers_of(mcp.as_ref()) });
        if self.o.flavor.system_prompt && !instructions.is_empty() {
            params["systemPrompt"] = system_prompt(&instructions);
        }
        if let Some(c) = &cursor {
            params["cursorId"] = json!(c);
        }
        let forked = rpc
            .request("session/fork", params, Some(OPEN_TIMEOUT))
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/fork", &e))?;
        let fork = str_at(&forked, "sessionId")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("{} がセッションの ID を返しませんでした。", self.o.flavor.name))?
            .to_string();
        let mut config = forked.get("configOptions").cloned().unwrap_or(Value::Null);
        // What the person chose for the session goes for its copy, which is no session here before it has it.
        if let Some(mode) = &chosen_mode {
            match self.permit_fork(&rpc, &fork, &config, mode).await {
                Ok(told) => config = told,
                Err(e) => {
                    self.let_go(&fork, rpc, true).await;
                    return Err(format!(
                        "フォーク先を、フォーク元で選ばれている権限（{}）にできなかったため、フォークしていません：{e}",
                        aside(mode)
                    ));
                }
            }
        }
        drop(unchanged);
        if let (Some(key), Some(keys)) = (mcp.as_ref().and_then(GashoMcp::key), &self.o.screen_keys) {
            keys.bind(key, &fork);
        }
        let now = now_ms();
        let saved = Saved {
            session_id: fork.clone(),
            cwd,
            name: Some(name.into()),
            launched_at: now,
            last_activity_at: now,
            level,
            model,
            profile,
            entries,
            cards,
            tools,
            switched,
            subtask,
            gassho_mode,
            account,
            dropped,
            dropped_said,
            chosen_mode: chosen_mode.clone(),
            ..Saved::default()
        };
        let (serial, heard, learnt, ran) = {
            let mut inner = self.lock();
            let heard = inner.take_early(&rpc, &fork);
            inner.serial += 1;
            let serial = inner.serial;
            let mut s = Session::new(serial, saved, self.o.flavor.kind);
            s.apply_config(&config, false);
            // Before what it heard is: that may tell the model the agent made it with, which it is to leave.
            let ran = (s.saved.model.clone(), s.saved.level.clone());
            if rpc.open() {
                s.rpc = Some(rpc.clone());
                s.hibernated = false;
            }
            inner.sessions.insert(fork.clone(), s);
            let learnt = learn(&mut inner.models, &config, false);
            (serial, heard, learnt, ran)
        };
        // The copy has the process now.
        drop(starting);
        if learnt {
            self.models_learnt();
        }
        for m in heard {
            self.on_incoming(&rpc, m);
        }
        // It may have told first of the mode it was made in, which it has left for this one. That mode's sandbox, if it
        // is being probed, tells nothing of this one's.
        if let Some(mode) = &chosen_mode
            && let Some(s) = self.lock().session(&fork, serial)
        {
            s.set_mode_told(mode);
            s.forget_sandbox_check();
            s.note_permission();
            s.permitted(mode);
        }
        // On the model and at the level of the session, as it is opened again.
        let (model, level) = ran;
        let (model_set, level_set) = self
            .switch(&fork, serial, model.as_deref(), level.as_deref(), false)
            .await;
        for e in [model_set.err(), level_set.err()].into_iter().flatten() {
            log!(
                "could not set the fork {fork} of {}'s session {id} as it ran {e}",
                self.o.flavor.name
            );
        }
        // A copy of a subtask is kept to what it was.
        if let Err(e) = self.set_mode(&fork, serial).await
            && self.unkept(&fork)
        {
            self.remove(&fork).await;
            return Err(format!("権限のモードを設定できませんでした：{e}"));
        }
        self.describe(&fork, serial).await;
        self.save().await;
        self.changed();
        self.schedule_sandbox_probe(&fork, serial);
        log!("forked {}'s session {id} as {fork}", self.o.flavor.name);
        Ok(fork)
    }

    /// Puts the copy `fork`, just made and no session here yet, in `mode`, of those its configOptions (`config`) offer.
    /// Its configOptions then, which say that it is in it; why not, as a line of the log has it (`util::aside`).
    async fn permit_fork(&self, rpc: &Arc<AcpRpc>, fork: &str, config: &Value, mode: &str) -> Result<Value, String> {
        let name = self.o.flavor.name;
        let list = config.as_array().map_or(&[][..], Vec::as_slice);
        let (_, choices) = select_of(list, "mode").ok_or_else(|| format!("{name} にモードの設定がありません。"))?;
        if !choices.iter().any(|(v, _)| v == mode) {
            return Err(format!("この {name} には {} のモードがありません。", aside(mode)));
        }
        let select = list.iter().find(|o| str_at(o, "category") == Some("mode"));
        let config_id = select.and_then(|o| str_at(o, "id")).unwrap_or("mode");
        let answer = rpc
            .request(
                "session/set_config_option",
                json!({ "sessionId": fork, "configId": config_id, "value": mode }),
                Some(REQUEST_TIMEOUT),
            )
            .await
            .map_err(|e| refused_at(self.o.flavor, "session/set_config_option", &e))?;
        let told = answer.get("configOptions").cloned().unwrap_or(Value::Null);
        let now = select_of(told.as_array().map_or(&[][..], Vec::as_slice), "mode").map(|(current, _)| current);
        if now.as_deref() != Some(mode) {
            return Err(format!(
                "{name} が、切り替えのあとも {} のモードのままです。",
                aside(now.unwrap_or_default())
            ));
        }
        Ok(told)
    }

    async fn save(&self) {
        if let Err(e) = self.try_save().await {
            log!("could not save {} {e}", self.o.file.display());
        }
    }

    /// save; why it could not be written.
    async fn try_save(&self) -> Result<(), String> {
        self.save_with(None).await
    }

    /// One write at a time, renamed over the file, so that an exit while writing leaves the last one. With `chosen`, the
    /// session of that id (and serial) has that mode chosen in the file, and then here: until it is written nothing sees
    /// it, and when it cannot be, the session has what it had.
    async fn save_with(&self, chosen: Option<(&str, u64, &str)>) -> Result<(), String> {
        let _one = self.saving.lock().await;
        let exiting = self.exiting.load(std::sync::atomic::Ordering::SeqCst);
        let mut list: Vec<Saved> = self.lock().sessions.values().map(|s| s.saved_now(exiting)).collect();
        if let Some((id, _, mode)) = chosen
            && let Some(saved) = list.iter_mut().find(|s| s.session_id == id)
        {
            saved.chosen_mode = Some(mode.into());
            saved.mode_unsettled = false;
        }
        let text = serde_json::to_string(&list).map_err(|e| json_error(&e))?;
        write_over(&self.o.file, text).await.map_err(|e| e.to_string())?;
        // Before the next write, which has what the session has here.
        if let Some((id, serial, mode)) = chosen
            && let Some(s) = self.lock().session(id, serial)
        {
            s.saved.chosen_mode = Some(mode.into());
            // It may have left Plan while this was written.
            s.saved.mode_unsettled = s.runs() && s.mode().is_some_and(|m| m != PLAN && m != mode);
        }
        Ok(())
    }

    /// Keeps what is known of agy's models (antigravity-models.json).
    async fn save_models(&self) {
        let _one = self.saving.lock().await;
        let Ok(text) = serde_json::to_string(&self.lock().models) else {
            return;
        };
        let file = self.models_file();
        if let Err(e) = write_over(&file, text).await {
            log!("could not save {} {e}", file.display());
        }
    }
}

/// Writes a file of gasho-daemon's (only its user reads it): renamed over the file, so that an exit while writing
/// leaves the last one.
async fn write_over(file: &std::path::Path, text: String) -> std::io::Result<()> {
    let tmp = file.with_extension("json.tmp");
    tokio::fs::write(&tmp, text).await?;
    gasho_os::fs::make_private(&tmp)?;
    tokio::fs::rename(&tmp, file).await
}

/// `mcpServers` of session/new, session/load and session/resume: Gasho's MCP server, when it is given.
fn servers_of(mcp: Option<&GashoMcp>) -> Value {
    match mcp {
        Some(mcp) => json!([mcp.acp()]),
        None => json!([]),
    }
}

/// The option that allows a call of a tool of Gasho's MCP server once, when the agent asks for one (the field
/// `server_in` of its rawInput is Gasho's; Flavor::mcp_server_in): such a call is not asked for.
pub(crate) fn gasho_tool_allowed(server_in: &str, params: &Map<String, Value>) -> Option<String> {
    let input = params.get("toolCall")?.get("rawInput")?;
    if str_at(input, server_in) != Some(crate::mcp::SERVER_NAME) {
        return None;
    }
    params
        .get("options")?
        .as_array()?
        .iter()
        .find(|o| str_at(o, "kind") == Some("allow_once"))
        .and_then(|o| str_at(o, "optionId"))
        .map(String::from)
}

/// A permission agy asks for, as Gasho's cards show it: allowed once or rejected once (agy offers nothing else), or
/// allowed from now on when the flavor offers it (codex-acp's allow_always: for the session, or Codex's rule). A tool of
/// a flavor shown as Codex is made of what was told of the call before too (`earlier`; codex_acp::permission_card).
fn permission_of(
    flavor: &Flavor,
    params: &Map<String, Value>,
    earlier: Option<&Value>,
) -> Option<(PermissionRequestInfo, Ask)> {
    let tool = params.get("toolCall")?;
    let options = params.get("options")?.as_array()?;
    let option = |kind: &str| {
        options
            .iter()
            .find(|o| str_at(o, "kind") == Some(kind))
            .and_then(|o| str_at(o, "optionId"))
            .map(String::from)
    };
    let title = str_at(tool, "title").unwrap_or("");
    let card = flavor
        .as_codex
        .then(|| crate::codex_acp::permission_card(earlier, tool, options));
    let always = flavor.always.then(|| match &card {
        Some(card) => crate::codex_acp::always_of(card, options),
        None => always_of(tool, options),
    });
    let (name, input, title) = match card {
        Some(card) => (
            card.name,
            card.input,
            if card.summary.is_empty() {
                title.to_string()
            } else {
                card.summary
            },
        ),
        None => {
            let name = str_at(tool, "name")
                .filter(|n| !n.is_empty())
                .unwrap_or(if title.is_empty() { flavor.name } else { title });
            let input = tool
                .get("rawInput")
                .or_else(|| tool.get("args"))
                .cloned()
                .unwrap_or(json!({}));
            (name.to_string(), input, title.to_string())
        }
    };
    let (always, always_said) = match always.flatten() {
        Some((option, said)) => (Some(option), Some(said)),
        None => (None, None),
    };
    let info = PermissionRequestInfo {
        browser: None,
        always: always_said,
        answer_as_message: None,
        unanswerable: None,
        screen: None,
        at: Int(now_ms()),
        id: format!("agy-{}", random_uuid()),
        input: clip(&stringify_pretty(&input), MAX_TOOL),
        plan: None,
        questions: None,
        summary: (!title.is_empty()).then(|| clip(&title, MAX_SUMMARY)),
        tool_name: clip(&name, MAX_SUMMARY),
    };
    Some((
        info,
        Ask::Permission {
            allow: option("allow_once"),
            deny: deny_of(flavor, options).or_else(|| option("reject_once")),
            always,
        },
    ))
}

/// The questions of Qwen Code's ask_user_question, which it asks as the permission to use that tool: its input has them
/// as that of Claude Code's AskUserQuestion does.
fn questions_in(params: &Map<String, Value>) -> Option<Vec<AskedQuestion>> {
    let tool = params.get("toolCall")?;
    if str_at(tool.get("_meta")?, "toolName") != Some("ask_user_question") {
        return None;
    }
    asked_questions(tool.get("rawInput")?.as_object()?)
}

/// The option that answers "allow from now on", and how the card names it. Codex's rule for such commands
/// (codex-acp's accept_execpolicy_amendment) is taken first, as the app-server's session offers it (codex_map's
/// command_always): it stays in Codex's rules and allows every command that starts so, in every session of Codex, and
/// its name says so. Else not asking again in the session (codex-acp's allow_for_session, an MCP tool's allow_session,
/// allow_permissions_session); else an MCP tool's allow_always, which stays for its calls to come. One Gasho cannot
/// name (allowing a host from now on) is not offered: the card would say less than it allows.
pub(crate) fn always_of(tool: &Value, options: &[Value]) -> Option<(String, String)> {
    let by_id = |id: &str| {
        options
            .iter()
            .find(|o| str_at(o, "kind") == Some("allow_always") && str_at(o, "optionId") == Some(id))
    };
    if let Some(rule) = by_id("accept_execpolicy_amendment") {
        // Its name quotes how the commands start: "... commands that start with `<prefix>`".
        let name = str_at(rule, "name").unwrap_or("");
        let prefix = name
            .find('`')
            .zip(name.rfind('`'))
            .filter(|(a, b)| a < b)
            .map(|(a, b)| &name[a + 1..b]);
        let said = match prefix {
            Some(p) => format!("ずっと・すべての Codex で、「{p}」で始まるコマンド"),
            None => "ずっと・すべての Codex で、同じ形のコマンド".to_string(),
        };
        return Some(("accept_execpolicy_amendment".into(), said));
    }
    let session = ["allow_for_session", "allow_session", "allow_permissions_session"]
        .into_iter()
        .find(|id| by_id(id).is_some());
    if let Some(id) = session {
        let said = if str_at(tool, "kind") == Some("execute") {
            "このセッションの間、同じコマンド"
        } else {
            "このセッションの間、同じ操作"
        };
        return Some((id.into(), said.into()));
    }
    by_id("allow_always").map(|_| ("allow_always".into(), "ずっと・すべての Codex で、このツール".into()))
}

/// The option that answers "deny" for a flavor shown as Codex: codex-acp offers two to reject once a command, and
/// "decline" goes on without running it as the app-server's session's "deny" does, where "cancel" ends the turn. The
/// order of the options is Codex's (its availableDecisions).
fn deny_of(flavor: &Flavor, options: &[Value]) -> Option<String> {
    if !flavor.as_codex {
        return None;
    }
    options
        .iter()
        .find(|o| str_at(o, "kind") == Some("reject_once") && str_at(o, "optionId") == Some("decline"))
        .and_then(|o| str_at(o, "optionId"))
        .map(String::from)
}

/// A question agy asks (elicitation/create, a form): each property with options is a question; "<key>_other" is the
/// free answer to "<key>".
pub(crate) fn question_of(params: &Map<String, Value>) -> Option<(PermissionRequestInfo, Ask)> {
    if params.get("mode").and_then(Value::as_str).is_some_and(|m| m != "form") {
        return None;
    }
    let props = params.get("requestedSchema")?.get("properties")?.as_object()?;
    let mut questions = Vec::new();
    let mut keys = Vec::new();
    for (key, p) in props {
        if key.strip_suffix("_other").is_some_and(|base| props.contains_key(base)) {
            continue;
        }
        let choices: Vec<(String, String)> = p
            .get("oneOf")
            .or_else(|| p.get("anyOf"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        let value = o
                            .get("const")
                            .map(|c| c.as_str().map(String::from).unwrap_or_else(|| c.to_string()))?;
                        Some((value.clone(), str_at(o, "title").map(String::from).unwrap_or(value)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let other = format!("{key}_other");
        questions.push(AskedQuestion {
            header: None,
            multi_select: None,
            options: choices
                .iter()
                .map(|(_, title)| AskedOption {
                    description: None,
                    label: title.clone(),
                    preview: None,
                })
                .collect(),
            question: str_at(p, "title")
                .or_else(|| str_at(p, "description"))
                .unwrap_or(key)
                .to_string(),
        });
        keys.push((
            key.clone(),
            choices.into_iter().map(|(v, _)| v).collect(),
            props.contains_key(&other).then_some(other),
        ));
    }
    if questions.is_empty() {
        return None;
    }
    let message = params.get("message").and_then(Value::as_str).unwrap_or("");
    let shown: Vec<Value> = questions
        .iter()
        .map(|q| json!({ "question": q.question, "options": q.options.iter().map(|o| o.label.clone()).collect::<Vec<_>>() }))
        .collect();
    let info = PermissionRequestInfo {
        browser: None,
        always: None,
        answer_as_message: None,
        unanswerable: None,
        screen: None,
        at: Int(now_ms()),
        id: format!("agy-{}", random_uuid()),
        input: clip(&stringify_pretty(&json!({ "questions": shown })), MAX_TOOL),
        plan: None,
        questions: Some(questions),
        summary: (!message.is_empty()).then(|| clip(message, MAX_SUMMARY)),
        tool_name: "AskUserQuestion".into(),
    };
    Some((info, Ask::Question(keys)))
}

pub(crate) fn reply_of(
    ask: &Ask,
    decision: PermissionDecision,
    answers: Option<&[QuestionAnswer]>,
) -> Result<Value, String> {
    use PermissionDecision as D;
    match ask {
        Ask::Permission { allow, deny, always } => {
            let option = match decision {
                D::Allow => allow.as_ref().ok_or("この確認は、許可できません。")?,
                // "cancelled" would cancel the whole turn; rejecting always would be more than was asked.
                D::Deny => deny.as_ref().ok_or("この確認は、拒否できません。")?,
                D::Always => always.as_ref().ok_or(NO_ALWAYS)?,
                _ => return Err(NO_ALWAYS.into()),
            };
            Ok(json!({ "outcome": { "outcome": "selected", "optionId": option } }))
        }
        Ask::Question(keys) => match decision {
            D::Deny => Ok(json!({ "action": "decline" })),
            D::Allow => {
                let mut content = Map::new();
                for (i, (key, values, other)) in keys.iter().enumerate() {
                    let a = answers.and_then(|a| a.get(i));
                    if let Some(v) = a
                        .and_then(|a| a.picked.first())
                        .and_then(|k| usize::try_from(k.0).ok())
                        .and_then(|k| values.get(k))
                    {
                        content.insert(key.clone(), json!(v));
                    }
                    if let Some(text) = a
                        .and_then(|a| a.text.as_deref())
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                    {
                        match other {
                            Some(o) => content.insert(o.clone(), json!(text)),
                            None => content.insert(key.clone(), json!(text)),
                        };
                    }
                }
                Ok(json!({ "action": "accept", "content": content }))
            }
            _ => Err(NO_ALWAYS.into()),
        },
    }
}

const NOT_ANSWERED: &str = "答えませんでした";

/// What the result of ask_question says: each question and its answer (the option picked, and what was written).
fn answer_text(
    info: &PermissionRequestInfo,
    decision: PermissionDecision,
    answers: Option<&[QuestionAnswer]>,
) -> String {
    if decision != PermissionDecision::Allow {
        return NOT_ANSWERED.into();
    }
    let questions = info.questions.as_deref().unwrap_or_default();
    let lines: Vec<String> = questions
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let a = answers.and_then(|a| a.get(i));
            let mut said: Vec<String> = a
                .map(|a| {
                    a.picked
                        .iter()
                        .filter_map(|k| usize::try_from(k.0).ok())
                        .filter_map(|k| q.options.get(k))
                        .map(|o| o.label.clone())
                        .collect()
                })
                .unwrap_or_default();
            if let Some(t) = a
                .and_then(|a| a.text.as_deref())
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                said.push(t.to_string());
            }
            let said = if said.is_empty() {
                NOT_ANSWERED.to_string()
            } else {
                said.join("、")
            };
            format!("「{}」→「{said}」", q.question)
        })
        .collect();
    if lines.is_empty() {
        NOT_ANSWERED.into()
    } else {
        lines.join("\n")
    }
}

fn cancelled(ask: &Ask) -> Value {
    match ask {
        Ask::Permission { .. } => json!({ "outcome": { "outcome": "cancelled" } }),
        Ask::Question(_) => json!({ "action": "cancel" }),
    }
}

/// Ends a process group (a command after "!" and what it started).
fn kill_group(group: u32) {
    if let Ok(pid) = i32::try_from(group) {
        gasho_os::process::signal_group(pid, gasho_os::process::SIGKILL);
    }
}

/// Reads the images of an input that has their files only; Err: the file that could not be read.
async fn read_images(input: &mut AgyInput) -> Result<(), String> {
    use base64::Engine;
    for image in input.images.iter_mut().filter(|i| i.data.is_empty()) {
        let bytes = tokio::fs::read(&image.path).await.map_err(|_| image.path.clone())?;
        image.data = base64::engine::general_purpose::STANDARD.encode(bytes);
    }
    Ok(())
}

/// A path as a file: URI, its bytes other than the unreserved ones and "/" percent-encoded (RFC 3986). On Windows,
/// file:///C:/… of a drive, and file://server/… of a share (RFC 8089).
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    let path = if cfg!(windows) {
        let path = path.replace('\\', "/");
        match path.strip_prefix("//") {
            Some(share) => share.to_string(),
            None if path.starts_with('/') => path,
            None => format!("/{path}"),
        }
    } else {
        path.to_string()
    };
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) || (cfg!(windows) && b == b':') {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// What "/" offers, from an available_commands_update: the commands agy listed, by name.
pub fn commands_of(update: &Value) -> Vec<SkillInfo> {
    update
        .get("availableCommands")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    Some(SkillInfo {
                        name: str_at(c, "name")?.to_string(),
                        description: str_at(c, "description").map(|d| clip(d, MAX_SUMMARY)),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---- finding agy ----

/// The version on `agy --version`'s line ("1.5.25").
pub fn agy_version_of(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|w| {
        let mut parts = w.split('.');
        let ok = parts.clone().count() >= 3 && parts.all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        ok.then(|| w.to_string())
    })
}

#[cfg(test)]
mod tests;
