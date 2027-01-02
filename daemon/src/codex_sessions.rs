// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions of Codex that Gasho started (codex-sessions.ts). Each is a thread of Codex's own app-server, which runs
// apart from gasho-daemon: gasho-daemon connects to it, keeps the ids of its threads in codex-threads.json (in the
// same form as the TypeScript version), and loads them again each time it connects, so a turn goes on while
// gasho-daemon restarts. Claude Code's sessions do not come through here. What a thread uses is counted by
// codex_tokens.rs and kept in the same file; the plan's usage limits (codex_limits.rs) are read on each connection.
//
// Each thread runs with an account of Codex (accounts.rs), and each account in use has an app-server of its own (its
// CODEX_HOME's), with its connection and its usage limits (4rtofl/Gasho.Epic#499). A thread started without one asked
// for runs with the default.
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{Shared, join_all};
use gasho_protocol::{
    AgentDefault, AgentModel, BackgroundTask, BackgroundTaskKind, CodexLimits, CommandResult, GitHubRepo, HookEvent,
    Int, PermissionDecision, QuestionAnswer, SandboxProblem, SessionInfo, SessionInfoHibernation, SessionParent,
    SessionProfile, SessionRepo, SessionStatus, SessionWorktree, SwitchField, TranscriptBlock, TranscriptEntry,
    TranscriptEntryRole, TranscriptTurn,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::task::AbortHandle;

use crate::codex::CodexServer;
use crate::codex_limits::{limits_of, snapshot_of_read};
use crate::codex_map::{
    CodexModel, CodexRequest, FAST_TIER, InputKind, ToolCall, agents_of, entries_of_item, entries_of_turn_end,
    error_message, event_summary, input_kind, last_agent_text, models_of, reply_of, request_of, session_status_of,
    skill_input, skill_path, skills_of, slash_name, stringify_pretty, text_of, tool_failed, tool_of, transcript_of,
    user_input, whole_text,
};
use crate::codex_permissions::{
    NOT_KEPT, NOT_NARROWED, NOT_OFFERED, OF_CHAT, OF_SUBTASK, Permission, Preset, Settings, with_defaults,
};
use crate::codex_rpc::{CodexRpc, Handler, Incoming, RpcError};
use crate::codex_sandbox::{self, Probed};
use crate::codex_tokens::{ThreadUsage, context_of, usage_of_breakdown};
use crate::dialogs::title_name;
use crate::g2::Cards;
use crate::g2::cards::Order;
use crate::launch::{Left, error, result, without};
use crate::log;
use crate::mcp::StartOptions;
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::limits::codex_spent;
use crate::orchestration::{Switched, Tell, not_given};
use crate::session_args::{GashoMcp, Tools};
use crate::terminal::BoxFuture;
use crate::transcript::{MAX_TASK_TITLE, first_command, first_line};
use crate::turns::{begun_by, turns_of};
use crate::util::{aside, filed, now_ms, shown};

/// Reconnecting: the first wait, and the longest (ms).
const RETRY_MIN: u64 = 1000;
const RETRY_MAX: u64 = 30_000;
const TURNS_PAGE: i64 = 100;
const ITEMS_PAGE: i64 = 200;
/// A listing of the threads: how many one page asks for, and how many it reads at most (as history.rs's MAX_READ).
const THREADS_PAGE: usize = 50;
const MAX_THREADS_READ: usize = 200;
/// How long the app-server of an account other than the default runs on once no thread runs with it (see stop_idle).
#[cfg(not(test))]
const IDLE_STOP_MS: i64 = 5 * 60_000;
#[cfg(test)]
const IDLE_STOP_MS: i64 = 0;
/// How long a failure to start or reach the app-server for a folder's past threads keeps them from trying it again.
const LIST_RETRY_AFTER: i64 = 5 * 60_000;
/// JSON-RPC's "method not found", for a request of the app-server that Gasho cannot answer.
const NOT_SUPPORTED: i64 = -32601;
/// Why nothing is saved any more (Inner::left).
const LEFT: &str = "gasho-daemon は終わるところです。";
const NO_SESSION: &str = "このセッションは見つかりません。";
const TASK_ENDED: &str = "このタスクは、もう終わっています。";
const NO_STOP_SHELL: &str = "Codex のバックグラウンドのシェルは、Gasho からは止められません。";
/// Why a session with no message yet cannot be forked: Claude Code has no transcript for it, Codex no rollout.
pub const NOTHING_SAID: &str = "このセッションには、まだ会話がありません。最初の発言のあとでフォークしてください。";
/// model/list: the most pages read.
const MODEL_PAGES: usize = 10;
const NOT_WORKING: &str = "作業中ではありません。";
/// How long a command for the shell or a compaction that Codex took may go without its turn starting before the thread's
/// status is read again: Codex answers some that it then refuses without a turn, or without a change of status.
#[cfg(not(test))]
const UNTOLD_CHECK_MS: u64 = 10_000;
#[cfg(test)]
const UNTOLD_CHECK_MS: u64 = 300;
/// What is told of a command for the shell or a compaction that Codex may have taken without Gasho knowing.
const MAY_HAVE_RUN: &str =
    "Codex との接続が切れたため、実行されたかどうか分かりません。もう一度送るかは、会話を見て決めてください。";
/// What a thread whose turn stopped as the app-server started again with another account is told.
pub const STOPPED_BY_SWITCH: &str =
    "Codex のアカウントを切り替えたため、作業中のターンが止まりました。続けるには、もう一度送ってください。";

/// What a thread whose turn the app-server did not go on with is told, once it is loaded again.
const TURN_CUT: &str = "Codex が止まったため、作業中のターンが中断しました。続けるには、もう一度送ってください。";

/// What is known of a folder: its repository, the repositories inside it, its worktree and branch.
#[derive(Clone, Debug, Default)]
pub struct Folder {
    pub github: Option<GitHubRepo>,
    pub repos: Option<Vec<SessionRepo>>,
    pub worktree: Option<SessionWorktree>,
    pub git_branch: Option<String>,
}

/// A thread just started, and why it does not start with a default of agent.defaults it was given.
pub struct ThreadStarted {
    pub thread_id: String,
    pub warning: Option<String>,
}

/// CodexOptions::start_server and stop_server, given the account.
pub type StartServer = Arc<dyn Fn(&str) -> BoxFuture<'static, Result<CodexServer, String>> + Send + Sync>;
pub type StopServer = Arc<dyn Fn(&str) -> BoxFuture<'static, ()> + Send + Sync>;
/// CodexOptions::command (and AgyOptions'): a command that a session's agent began to run, given (the session, the
/// command).
pub type CommandStarted = Arc<dyn Fn(&str, &str) + Send + Sync>;

pub struct CodexOptions {
    /// Where the threads are kept.
    pub file: PathBuf,
    /// gasho-daemon's version, told to the app-server.
    pub version: String,
    /// The rule a thread is started with (session_args::codex_instructions), after the person's own, as it is when the
    /// thread starts: it depends on the tools of Gasho's MCP server it is given.
    pub instructions: Arc<dyn Fn(Tools) -> String + Send + Sync>,
    /// Gasho's MCP server (`gasho-daemon mcp`), when the program that runs it is known.
    pub mcp: Option<GashoMcp>,
    /// The tools of Gasho's MCP server that a thread started now is given, with the paragraphs of the rule on them. A
    /// thread keeps what it was started with: when it is loaded again,
    /// and in its forks.
    pub mcp_tools: Arc<dyn Fn() -> Tools + Send + Sync>,
    /// The keys of the screen tools (daemon/screen.rs): without them, no thread is given the screen tools.
    pub screen_keys: Option<Arc<dyn crate::session_args::ScreenKeys>>,
    /// Starts the app-server of an account (accounts.rs's id) if it does not run; gives its socket, and whether it was
    /// started then.
    pub start_server: StartServer,
    /// Stops the app-server that start_server started for an account, in this gasho-daemon or an earlier one; not one
    /// started apart from it since.
    pub stop_server: StopServer,
    /// The accounts whose app-server an earlier gasho-daemon started: it may run still.
    pub started_before: Vec<String>,
    /// The default account of Codex now: a thread started without an account runs with it, and a folder's past threads
    /// are listed by its app-server.
    pub default_account: Arc<dyn Fn() -> String + Send + Sync>,
    pub describe: Arc<dyn Fn(String) -> BoxFuture<'static, Option<Folder>> + Send + Sync>,
    pub changed: Arc<dyn Fn() + Send + Sync>,
    pub event: Arc<dyn Fn(HookEvent) + Send + Sync>,
    pub append: Arc<dyn Fn(String, Vec<TranscriptEntry>) + Send + Sync>,
    /// A turn that the entries just appended began (transcript.turn): (the thread, the turn). Told of a thread whose
    /// conversation has been read (a page asked for, or a turn titled).
    pub turn: Arc<dyn Fn(String, TranscriptTurn) + Send + Sync>,
    /// A turn that ended as completed, with the agent's last message: (the thread, the message), to title the turn.
    pub turn_ended: Arc<dyn Fn(String, String) + Send + Sync>,
    /// A command that a thread's agent began to run (a commandExecution, not one typed after "!"), as the agent wrote
    /// it: (the thread, the command).
    pub command: CommandStarted,
    /// The models Codex offers changed (see models).
    pub models_changed: Arc<dyn Fn() + Send + Sync>,
    /// What a thread has used per day, for the home screen's heatmap (TokenDays).
    pub tokens: Arc<dyn Fn(String, IndexMap<String, i64>) + Send + Sync>,
    /// What TokenDays has counted for a thread per day: a thread opened again adds to it.
    pub counted_days: Arc<dyn Fn(&str) -> Days + Send + Sync>,
    /// Whether the threads' sandbox is probed (codex_sandbox.rs): on Linux.
    pub probe_sandbox: bool,
    /// How long the app-server may take to answer a probe.
    pub sandbox_probe_timeout: Duration,
}

/// An input waiting for a thread, as codex-threads.json saves it. The one type of Codex's queue: its text, the images
/// Codex is to see with it (their paths on this machine, sent as localImage), and the model and effort level to switch
/// to first. This version sends all of them. A saved input without some of these fields (an older version's) is read
/// with them empty.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexInput {
    /// The request that asked for it (session.input): what session.cancelInput takes. None for one from the control
    /// socket that names none, and for one an older version saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// When sending it began (ms), saved before turn/start: only such an input may have been taken by Codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing_at: Option<Int>,
    /// Codex may have taken it without Gasho knowing (see `typing_at`): the thread's turns tell (recheck_sent).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recheck: bool,
    /// Typed in Gasho's screen: a text that starts with "!" runs in the shell. From the control socket (and in a saved
    /// input of a version without the shell) it goes to the model as a message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shell: bool,
    /// 「回答を簡略化」 from this input on (session.input's `simplify`): the thread's own takes it when it is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simplify: Option<bool>,
    /// The Gassho mode from this input on (session.input's `gasshoMode`), likewise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gassho_mode: Option<bool>,
    /// Fast and Plan to switch to first (session.input's `fast` and `plan`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<bool>,
    /// It is the thread's goal from now on (session.input's `goal`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goal: bool,
    /// session.input's `orchestration`. Of an input waiting: true, to a thread without the tools, which it is given
    /// before the input is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestration: Option<bool>,
}

type Opening = Shared<BoxFuture<'static, Result<Arc<CodexRpc>, String>>>;
/// Tokens per day (Japan Standard Time).
type Days = IndexMap<String, i64>;
type Loading = Shared<BoxFuture<'static, Result<(), String>>>;
type Stopping = Shared<BoxFuture<'static, ()>>;
type Listing = Shared<BoxFuture<'static, Option<Vec<Value>>>>;
/// A folder, and whether the folders inside it are in too.
type ListKey = (String, bool);

/// A conversation read, and the ids of its entries.
struct Known {
    entries: Vec<TranscriptEntry>,
    ids: HashSet<String>,
}

impl Known {
    fn new(entries: Vec<TranscriptEntry>) -> Known {
        let ids = entries.iter().map(|e| e.uuid.clone()).collect();
        Known { entries, ids }
    }
}

struct Thread {
    /// Tells this thread from one added later under the same id.
    serial: u64,
    info: SessionInfo,
    launched_at: i64,
    /// The account of Codex it runs with: it is a thread of that account's app-server.
    account: String,
    /// None for a thread kept by a gasho-daemon that did not count its tokens, until Codex reports them.
    usage: Option<ThreadUsage>,
    /// Inputs waiting for the thread to become idle, the next one first. Saved with it as managed.json saves those of
    /// Claude Code's sessions: the text, and when sending it began (`typing_at`). One that Codex may have taken without
    /// Gasho knowing (gasho-daemon stopped, or the connection ended, before turn/start was answered) is marked
    /// `recheck`, and is looked for in the thread's turns before anything is sent (recheck_sent).
    queue: VecDeque<CodexInput>,
    sending: bool,
    /// Started without a name: it is named after its first message, as Codex names no thread itself.
    auto_name: bool,
    /// The tools of Gasho's MCP server it was started with (CodexOptions::mcp_tools): it is given the server again when
    /// it is loaded again.
    tools: Tools,
    /// How the person has switched its orchestration tools, while it has them (`tools`).
    orchestration: Switched,
    /// It is in the Gassho mode (gassho_mode.rs), and its conversation has the rule of it, as Codex was last told
    /// (tell_gassho_mode). A fork has both, as it has the conversation.
    gassho_mode: bool,
    gassho_told: bool,
    /// Held while Codex is told of it until `gassho_told` says so, and while the thread is copied: a copy is made of a
    /// conversation that is as `gassho_told` says.
    gassho_telling: Arc<tokio::sync::Mutex<()>>,
    /// It is a subtask that another session gave: what it is kept to, given again as its tools are.
    subtask: Option<Subtask>,
    /// How far it goes without asking the person, as Codex last told: Access::Read until it has.
    access: Access,
    /// Its permissions: what it has, and what the person chose (set_permissions).
    permission: Permission,
    /// It is loaded, with what the person chose: what Codex tells of its settings since is what they were changed to.
    /// Not while it is hibernated or being loaded again: what it is loaded with, no one chose (permit_again).
    permitted: bool,
    /// Held while its permissions are changed, while it is loaded again, while it is copied, and from before an input is
    /// sent until its turn has started: no turn starts with permissions that are being changed, none with those that the
    /// person narrowed in vain, and no copy is made with any but those the thread has. Taken before `gassho_telling`,
    /// and never while a connection is waited for, which loads the threads again.
    permitting: Arc<tokio::sync::Mutex<()>>,
    /// Its sandbox, as Codex last told; why that could not start, as its last probe told; and the number of that probe,
    /// so that what an older one tells is left out (schedule_sandbox_probe). None of them is saved.
    sandbox_policy: Option<Value>,
    sandbox_problem: Option<SandboxProblem>,
    sandbox_check_gen: u64,
    /// Codex keeps a conversation for it (it has had a message): only such a thread can be loaded again once the
    /// app-server has unloaded it.
    materialized: bool,
    /// Hibernated (when, in ms): Gasho has left the thread, so that the app-server unloads it; an input loads it again.
    hibernated: Option<i64>,
    /// Leaving the thread to hibernate it, not answered yet: it is loaded again only after that. Or left to be loaded
    /// again at once (give_orchestration).
    leaving: bool,
    /// Being loaded again after it hibernated.
    waking: bool,
    /// Why it could not be loaded again after it hibernated.
    resume_error: Option<String>,
    /// The turn going on, and the last one that ended (its turn/start may be answered after it ended).
    turn_id: Option<String>,
    last_turn_ended: Option<String>,
    /// The last turn stopped at a usage limit.
    spent: bool,
    /// How many turns have started: a command for the shell and a compaction start one that their answer does not name.
    turns_started: u64,
    /// The input that started the turn going on.
    sent_text: Option<String>,
    said: Option<String>,
    pending: IndexMap<String, CodexRequest>,
    /// The requests already notified: the app-server sends those still open again after a reconnection.
    notified: HashSet<String>,
    /// Commands and file changes under way.
    items: HashMap<String, Value>,
    /// The tools of this turn under way, by their item's id, in the order they started.
    calls: IndexMap<String, Called>,
    /// What runs in the background: commands still running when their turn ended (by their item's id), and subagents
    /// while they work (by their thread's id).
    background: IndexMap<String, BackgroundTask>,
    /// It was working when the connection ended, or when the gasho-daemon before did: until it is loaded again.
    was_active: bool,
    /// The entries of this turn that the browsers were told, by uuid: what they lack once the thread is loaded again is
    /// told then (see catch_up).
    told: HashSet<String>,
    /// Loading it failed: when it is tried again, and how long the next wait is.
    resume_timer: Option<AbortHandle>,
    resume_retry_ms: u64,
    transcript: Option<Known>,
    /// The G2RUSL texts the thread passed through g2_check (g2.rs), from its items: those of a thread not read yet are
    /// the ones that ended since.
    cards: Cards,
    /// The order in which what is appended is sent (`appended`).
    order: Order,
    loading: Option<Loading>,
    /// What came in while the conversation was read.
    buffered: Vec<TranscriptEntry>,
}

impl Thread {
    fn set_name(&mut self, name: Option<String>) {
        self.info.title = name.clone();
        self.info.name = name;
    }

    fn stop_resume_retry(&mut self) {
        if let Some(h) = self.resume_timer.take() {
            h.abort();
        }
    }

    fn active(&self) -> bool {
        matches!(self.info.status, SessionStatus::Busy | SessionStatus::Waiting)
    }

    /// Whether the connection has anything to do for it: a hibernated thread needs one only to come back.
    fn needs_connection(&self) -> bool {
        self.hibernated.is_none() || self.waking || !self.queue.is_empty()
    }

    /// Whether it has been left alone long enough, with nothing under way, to be hibernated (as may_hibernate of
    /// hibernate.rs decides for Claude Code's sessions).
    fn may_hibernate(&self, now: i64, after_ms: i64) -> bool {
        if self.hibernated.is_some() || !self.materialized || self.info.status != SessionStatus::Idle {
            return false;
        }
        if !self.queue.is_empty() || self.sending || self.turn_id.is_some() {
            return false;
        }
        if !self.pending.is_empty() || !self.items.is_empty() {
            return false;
        }
        let last = self.info.last_activity_at.map_or(0, |a| a.0).max(self.launched_at);
        now - last >= after_ms
    }

    /// Names a thread started without a name after its first message that says something (name_line); returns the name
    /// to tell Codex.
    fn name_after(&mut self, text: &str) -> Option<String> {
        if !self.auto_name {
            return None;
        }
        if self.info.name.as_deref().is_some_and(|n| !n.is_empty()) {
            self.auto_name = false;
            return None;
        }
        let name = name_line(text).and_then(title_name)?;
        self.auto_name = false;
        self.set_name(Some(name.clone()));
        Some(name)
    }

    /// Adds entries to the conversation read; returns those new to it, for the browsers.
    fn add_entries(&mut self, entries: Vec<TranscriptEntry>) -> Vec<TranscriptEntry> {
        if entries.is_empty() {
            return entries;
        }
        if self.loading.is_some() {
            self.buffered.extend(entries.iter().cloned());
        }
        let known = self.transcript.as_ref().map_or(&self.told, |k| &k.ids);
        let added: Vec<TranscriptEntry> = entries.into_iter().filter(|e| !known.contains(&e.uuid)).collect();
        self.told.extend(added.iter().map(|e| e.uuid.clone()));
        if let Some(k) = &mut self.transcript {
            for e in &added {
                k.ids.insert(e.uuid.clone());
                k.entries.push(e.clone());
            }
        }
        added
    }

    /// The sandbox to probe: none of a chat, of a hibernated thread, nor of one that Codex runs without its sandbox.
    fn sandbox_to_probe(&self) -> Option<&Value> {
        let probed = self.info.profile != Some(SessionProfile::Chat) && self.hibernated.is_none();
        self.sandbox_policy
            .as_ref()
            .filter(|p| probed && codex_sandbox::needs_probe(p))
    }

    /// Leaves out what the probe under way will tell, and what the last one told; whether that was a problem.
    fn forget_sandbox_check(&mut self) -> bool {
        self.sandbox_check_gen += 1;
        self.sandbox_problem.take().is_some()
    }

    /// Takes its sandbox as Codex tells it; whether it is another, of which nothing is known yet.
    fn take_sandbox_policy(&mut self, settings: &Value) -> bool {
        let policy = codex_sandbox::policy_of(settings);
        // Codex tells the fields that what it was given leaves out (permit).
        if policy.as_ref().map(with_defaults) == self.sandbox_policy.as_ref().map(with_defaults) {
            return false;
        }
        self.sandbox_policy = policy;
        self.forget_sandbox_check();
        true
    }

    /// Whether its orchestration tools answer; None without them.
    fn orchestration(&self) -> Option<bool> {
        self.tools.orchestration.then_some(!self.orchestration.off)
    }

    /// Whether it runs with Fast and in Plan, where `settings` (the answer to thread/start or thread/resume, or
    /// thread/settings/updated's) says so.
    fn note_switches(&mut self, settings: &Value) {
        if let Some(tier) = settings.get("serviceTier") {
            self.info.fast = (tier.as_str() == Some(FAST_TIER)).then_some(true);
        }
        if let Some(mode) = settings.pointer("/collaborationMode/mode").and_then(Value::as_str) {
            self.info.plan = (mode == "plan").then_some(true);
        }
    }

    /// Whether the person may change its permissions: a chat has those of a chat, and what another session gave has
    /// those it was given (Subtask).
    fn unchangeable(&self) -> Option<&'static str> {
        match (&self.info.profile, &self.subtask) {
            (Some(_), _) => Some(OF_CHAT),
            (None, Some(_)) => Some(OF_SUBTASK),
            (None, None) => None,
        }
    }

    /// The person chose `preset`, and it has it; whether its sandbox is another now, of which nothing is known yet.
    fn permit(&mut self, preset: Preset) -> bool {
        self.permission.chose(preset);
        self.access = self.permission.access();
        let given = self.permission.params(&self.info.session_id, preset);
        self.take_sandbox_policy(&given)
    }

    /// What thread/start and thread/resume say of the thread (`r`: their answer).
    fn apply_thread(&mut self, thread: &Value, r: &Value) {
        if let Some(cwd) = thread.get("cwd").and_then(Value::as_str) {
            self.info.cwd = cwd.into();
        }
        if let Some(name) = thread.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
            self.set_name(Some(name.into()));
        }
        if thread
            .get("preview")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.is_empty())
        {
            self.materialized = true;
        }
        if let Some(at) = thread.get("createdAt").and_then(Value::as_f64) {
            self.info.started_at = Int::from_f64(at * 1000.0);
        }
        if let Some(at) = thread
            .get("updatedAt")
            .and_then(Value::as_f64)
            .and_then(|a| Int::from_f64(a * 1000.0))
        {
            let last = self.info.last_activity_at.map_or(0, |l| l.0);
            self.info.last_activity_at = Some(Int(last.max(at.0)));
        }
        if let Some(m) = str_at(r, "model").filter(|m| !m.is_empty()) {
            self.info.model = Some(m.into());
        }
        if let Some(e) = str_at(r, "reasoningEffort").filter(|e| !e.is_empty()) {
            self.info.agent_effort = Some(e.into());
        }
        self.note_switches(r);
        self.access = Access::of_codex(r);
        self.permission.told(Settings::of(r));
        self.take_sandbox_policy(r);
        self.info.status = session_status_of(thread.get("status"));
    }
}

/// A tool under way, as its start was told (see tool_started); a command's input, to list it once it runs in the
/// background.
struct Called {
    tool: String,
    summary: String,
    command: Option<String>,
    at: i64,
}

/// A subagent that a thread started: Codex runs it as a thread of its own.
struct Agent {
    parent: String,
    title: String,
    at: i64,
    /// The turn it works in.
    turn: Option<String>,
    calls: IndexMap<String, Called>,
}

impl Agent {
    fn task(&self, id: &str) -> BackgroundTask {
        BackgroundTask {
            command: None,
            id: id.into(),
            kind: BackgroundTaskKind::Agent,
            started_at: Some(Int(self.at)),
            title: self.title.clone(),
        }
    }
}

/// What the hooks of a tool's start or end say: the hook, its summary, the tool.
type Told = (&'static str, Option<String>, Option<String>);

/// A tool of the agent's: a command typed after "!" is none (Claude Code runs no hook for its shell mode either).
fn agent_tool(item: &Value) -> Option<ToolCall> {
    tool_of(item).filter(|_| str_at(item, "source") != Some("userShell"))
}

/// The command an agent's commandExecution runs, as the agent wrote it (without the shell Codex wraps it in).
pub(crate) fn command_of(item: &Value) -> Option<String> {
    if str_at(item, "type") != Some("commandExecution") || str_at(item, "source") == Some("userShell") {
        return None;
    }
    let command = str_at(item, "command")?;
    Some(crate::codex_map::unwrapped(command).unwrap_or_else(|| command.to_string()))
}

/// A tool's start, told as Claude Code's PreToolUse; the tool is kept for its end.
fn tool_started(calls: &mut IndexMap<String, Called>, item: &Value) -> Option<Told> {
    let call = agent_tool(item)?;
    let summary = call.hook_summary();
    let command = match &call.input {
        Value::Object(input) if str_at(item, "type") == Some("commandExecution") => first_command(input),
        _ => None,
    };
    calls.insert(
        text_of(item.get("id")),
        Called {
            tool: call.name.clone(),
            summary: summary.clone(),
            command,
            at: now_ms(),
        },
    );
    Some(("PreToolUse", Some(summary), Some(call.name)))
}

/// A tool's end, told as its start was: PostToolUse, or PostToolUseFailure when it failed. One whose start was not
/// seen is told while the turn goes on; once the turn has ended (a command that ran on in the background), no more.
fn tool_ended(calls: &mut IndexMap<String, Called>, item: &Value, in_turn: bool) -> Option<Told> {
    let call = agent_tool(item)?;
    let (tool, summary) = match calls.shift_remove(&text_of(item.get("id"))) {
        Some(c) => (c.tool, c.summary),
        None if in_turn => (call.name.clone(), call.hook_summary()),
        None => return None,
    };
    let event = if tool_failed(item) {
        "PostToolUseFailure"
    } else {
        "PostToolUse"
    };
    Some((event, Some(summary), Some(tool)))
}

/// The subagents a call started, each listed as work in the background of the thread that started it.
fn spawned(item: &Value, parent: &str) -> Vec<(String, Agent)> {
    if str_at(item, "type") != Some("collabAgentToolCall") || str_at(item, "tool") != Some("spawnAgent") {
        return Vec::new();
    }
    let title = first_line(item.get("prompt"), MAX_TASK_TITLE).unwrap_or_else(|| "Agent".into());
    agents_of(item)
        .into_iter()
        .map(|id| {
            let agent = Agent {
                parent: parent.into(),
                title: title.clone(),
                at: now_ms(),
                turn: None,
                calls: IndexMap::new(),
            };
            (id, agent)
        })
        .collect()
}

#[derive(Default)]
struct Inner {
    threads: IndexMap<String, Thread>,
    /// The subagents of the threads, by their own thread's id.
    agents: HashMap<String, Agent>,
    /// The app-servers, by the account they run with.
    servers: HashMap<String, Server>,
    serial: u64,
    /// The models Codex offers (model/list), once read; none when it offers none.
    models: Option<Vec<AgentModel>>,
    /// Launches, forks and openings again under way, which need the connection.
    holds: usize,
    /// The past threads of a folder as they were last read, and those being read.
    listed: HashMap<ListKey, Vec<Value>>,
    listing: HashMap<ListKey, Listing>,
    /// When starting or reaching the app-server for a folder's past threads last failed.
    list_failed_at: Option<i64>,
    /// Counts the connections opened, so that what an older one tells about the limits is left out.
    connection: u64,
    /// The threads whose turn was under way when the app-server of their account was left (see leave): told so once
    /// loaded again, rather than only that they stopped.
    switched: HashSet<String>,
    /// gasho-daemon is ending, and has written the threads for the last time (detach_all): their file is that of the
    /// gasho-daemon that starts next.
    left: bool,
}

/// The app-server of an account, and the connection to it.
struct Server {
    rpc: Option<Arc<CodexRpc>>,
    opening: Option<Opening>,
    retry_timer: Option<AbortHandle>,
    retry_ms: u64,
    /// The app-server was started by gasho-daemon (not running already when it was asked for): this one, or an earlier
    /// one (CodexOptions::started_before).
    started_here: bool,
    /// Stopping the app-server: it is started again only after that.
    stopping: Option<Shared<BoxFuture<'static, ()>>>,
    /// The plan's usage limits as Codex last told them on this connection: the account's, shown in its threads. A new
    /// connection starts without them, since the app-server may have started again with another login.
    limits: Option<CodexLimits>,
    /// The number of this connection (Inner::connection).
    connection: u64,
    /// account/rateLimits/updated told the limits on this connection: the answer to its read, which may have been
    /// made before, gives only the plan then.
    limits_updated: bool,
    /// Since when no thread has run with its account (see stop_idle).
    unused_since: Option<i64>,
}

impl Default for Server {
    fn default() -> Server {
        Server {
            rpc: None,
            opening: None,
            retry_timer: None,
            retry_ms: RETRY_MIN,
            started_here: false,
            stopping: None,
            limits: None,
            connection: 0,
            limits_updated: false,
            unused_since: None,
        }
    }
}

/// Keeps the connection while a thread is being taken in (see CodexSessions::leave_if_unused).
struct Hold(Arc<CodexSessions>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.lock().holds -= 1;
    }
}

impl Inner {
    fn thread(&mut self, id: &str, serial: u64) -> Option<&mut Thread> {
        self.threads.get_mut(id).filter(|t| t.serial == serial)
    }

    fn server(&mut self, account: &str) -> &mut Server {
        self.servers.entry(account.into()).or_default()
    }

    /// The connection to the app-server of `account`, open or not.
    fn rpc_of(&self, account: &str) -> Option<Arc<CodexRpc>> {
        self.servers.get(account).and_then(|s| s.rpc.clone())
    }

    /// Whether `rpc` is the connection to an app-server still (not one left since).
    fn rpc_is(&self, rpc: &Arc<CodexRpc>) -> bool {
        self.servers
            .values()
            .any(|s| s.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc)))
    }

    /// Whether a thread runs with `account`, or needs its app-server.
    fn uses(&self, account: &str) -> bool {
        self.threads.values().any(|t| t.account == account)
    }
}

/// What a turn's end or an item gave: entries for the browsers, and events for the Gasho server.
#[derive(Default)]
struct Said {
    appended: Vec<TranscriptEntry>,
    events: Vec<Told>,
    /// The commands the agent began to run.
    commands: Vec<String>,
    /// The turn ended as completed: what the agent said last, to title it.
    ended: Option<String>,
}

pub struct CodexSessions {
    o: CodexOptions,
    inner: Mutex<Inner>,
    /// One write of the file at a time.
    saving: tokio::sync::Mutex<()>,
}

fn session_info(thread_id: &str, cwd: &str, at: i64) -> SessionInfo {
    serde_json::from_value(json!({
        "sessionId": thread_id, "agent": "codex", "cwd": cwd, "status": "unknown", "rcMode": "none", "prLinks": [],
        "managed": true, "startedAt": at, "lastActivityAt": at,
    }))
    .expect("a session of Codex")
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn is_rpc_failure(e: &RpcError, text: &str) -> bool {
    matches!(e, RpcError::Failed { message, .. } if message.contains(text))
}

impl CodexSessions {
    pub fn new(o: CodexOptions) -> Arc<CodexSessions> {
        let mut inner = Inner::default();
        for account in &o.started_before {
            inner.server(account).started_here = true;
        }
        Arc::new(CodexSessions {
            o,
            inner: Mutex::new(inner),
            saving: tokio::sync::Mutex::new(()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    /// The inputs still to be typed into the threads (waitingInputs): an update waits for them. A hibernated thread's
    /// are saved with it, unless it is coming back and they are about to be sent.
    pub fn waiting_inputs(&self) -> usize {
        self.lock()
            .threads
            .values()
            .filter(|t| t.hibernated.is_none() || t.waking)
            .map(|t| t.queue.len())
            .sum()
    }

    /// An input waiting to be typed into the thread `id` (made in `cwd` when there is none), as `input` leaves it
    /// while the thread is busy.
    #[cfg(all(test, unix))]
    pub(crate) fn wait_for_tests(&self, id: &str, cwd: &str, text: &str) {
        let mut inner = self.lock();
        if !inner.threads.contains_key(id) {
            let account = (self.o.default_account)();
            add(&mut inner, id, cwd, None, None, &account);
        }
        if let Some(t) = inner.threads.get_mut(id) {
            t.queue.push_back(CodexInput {
                text: text.into(),
                shell: true,
                ..CodexInput::default()
            });
        }
    }

    fn changed(&self) {
        (self.o.changed)();
    }

    /// Reads the threads kept, and connects to go on with them.
    pub async fn load(self: &Arc<Self>) {
        let file = &self.o.file;
        let text = match tokio::fs::read_to_string(file).await {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept {e}",
                    file.display()
                );
                return;
            }
        };
        let list = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(list)) => list,
            Ok(_) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept (not a list)",
                    file.display()
                );
                return;
            }
            Err(e) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept {e}",
                    file.display()
                );
                return;
            }
        };
        let mut days = Vec::new();
        // One kept by a version without accounts ran with the default.
        let default = (self.o.default_account)();
        let accounts = {
            let mut inner = self.lock();
            for s in &list {
                if let (Some(id), Some(cwd)) = (str_at(s, "threadId"), str_at(s, "cwd")) {
                    let at = s.get("launchedAt").and_then(Int::from_json).map(|i| i.0);
                    let account = str_at(s, "account").unwrap_or(&default);
                    let serial = add(&mut inner, id, cwd, str_at(s, "name").map(String::from), at, account);
                    let parent = s
                        .get("launchedBy")
                        .cloned()
                        .and_then(|p| serde_json::from_value(p).ok());
                    if let Some(t) = inner.thread(id, serial) {
                        t.info.launched_by = parent;
                        t.info.profile = crate::chat::profile_of(str_at(s, "profile"));
                        t.info.simplify = s.get("simplify").and_then(Value::as_bool).filter(|on| *on);
                        t.info.fast = s.get("fast").and_then(Value::as_bool).filter(|on| *on);
                        t.info.plan = s.get("plan").and_then(Value::as_bool).filter(|on| *on);
                        t.auto_name = s.get("autoName").and_then(Value::as_bool) == Some(true);
                        t.tools = Tools {
                            visuals: s.get("visuals").and_then(Value::as_bool) == Some(true),
                            steps: s.get("steps").and_then(Value::as_bool) == Some(true),
                            no_screen: s.get("noScreen").and_then(Value::as_bool) == Some(true),
                            table: s.get("tables").and_then(Value::as_bool) == Some(true),
                            browser: s.get("browser").and_then(Value::as_bool) == Some(true),
                            g2rusl: s.get("g2rusl").and_then(Value::as_bool) == Some(true),
                            orchestration: s.get("orchestration").and_then(Value::as_bool) == Some(true),
                            ..Tools::default()
                        };
                        t.orchestration = s
                            .get("switched")
                            .and_then(|s| serde_json::from_value(s.clone()).ok())
                            .unwrap_or_default();
                        t.gassho_mode = s.get("gasshoMode").and_then(Value::as_bool) == Some(true);
                        t.gassho_told = s.get("gasshoTold").and_then(Value::as_bool) == Some(true);
                        t.subtask = s.get("subtask").and_then(|s| serde_json::from_value(s.clone()).ok());
                        t.permission = s
                            .get("permission")
                            .and_then(|p| serde_json::from_value(p.clone()).ok())
                            .unwrap_or_default();
                        t.access = t.permission.access();
                        t.hibernated = s
                            .get("hibernated")
                            .and_then(|h| h.get("at"))
                            .and_then(Int::from_json)
                            .map(|i| i.0);
                        t.was_active = s.get("turn").and_then(Value::as_bool) == Some(true);
                        t.told = s
                            .get("told")
                            .and_then(|told| serde_json::from_value(told.clone()).ok())
                            .unwrap_or_default();
                        // Only a thread with a conversation is hibernated.
                        t.materialized = t.hibernated.is_some();
                        t.queue = s
                            .get("inputs")
                            .and_then(|i| serde_json::from_value::<Vec<CodexInput>>(i.clone()).ok())
                            .unwrap_or_default()
                            .into();
                        for q in &mut t.queue {
                            q.recheck |= q.typing_at.is_some();
                        }
                        if let Some(usage) = s.get("usage").and_then(ThreadUsage::from_json) {
                            days.push((id.to_string(), usage.days().clone()));
                            t.usage = Some(usage);
                        }
                    }
                }
            }
            let mut accounts: Vec<String> = inner
                .threads
                .values()
                .filter(|t| t.needs_connection())
                .map(|t| t.account.clone())
                .collect();
            accounts.sort();
            accounts.dedup();
            accounts
        };
        // Told again: they replace what was recorded, so nothing counts twice.
        for (id, d) in days {
            (self.o.tokens)(id, d);
        }
        for account in accounts {
            self.connect_in_background(&account);
        }
    }

    pub fn has(&self, session_id: &str) -> bool {
        self.lock().threads.contains_key(session_id)
    }

    /// Whether the session is a chat (chat.rs).
    pub fn is_chat(&self, session_id: &str) -> bool {
        self.lock()
            .threads
            .get(session_id)
            .is_some_and(|t| t.info.profile.is_some())
    }

    /// The account of Codex a session runs with.
    pub fn account_of(&self, session_id: &str) -> Option<String> {
        self.lock().threads.get(session_id).map(|t| t.account.clone())
    }

    /// The sessions that run with the account `account`.
    pub fn sessions_with_account(&self, account: &str) -> Vec<String> {
        self.lock()
            .threads
            .values()
            .filter(|t| t.account == account)
            .map(|t| t.info.session_id.clone())
            .collect()
    }

    /// The folder of a session of Codex.
    pub fn cwd_of(&self, session_id: &str) -> Option<String> {
        self.lock().threads.get(session_id).map(|t| t.info.cwd.clone())
    }

    /// Whether the orchestration tools of the thread `session_id` answer (Tools::orchestration), or the person has
    /// switched them off; None without them.
    pub fn orchestration(&self, session_id: &str) -> Option<bool> {
        self.lock().threads.get(session_id)?.orchestration()
    }

    /// Whether the thread `session_id` was started with the tables of a reply (Tools::table).
    pub fn has_tables(&self, session_id: &str) -> bool {
        self.tools_of(session_id).table
    }

    /// Whether the thread `session_id` was started with the browser tools (Tools::browser).
    pub fn has_browser(&self, session_id: &str) -> bool {
        self.tools_of(session_id).browser
    }

    /// Whether the thread `session_id` was started with the interactive cards of a reply (Tools::g2rusl).
    pub fn has_g2rusl(&self, session_id: &str) -> bool {
        self.tools_of(session_id).g2rusl
    }

    /// Whether the thread `session_id` was started without the screen tools (Tools::no_screen).
    pub fn has_no_screen(&self, session_id: &str) -> bool {
        self.tools_of(session_id).no_screen
    }

    /// Makes `parent` the session that started the threads among `ids`, for good.
    pub async fn set_parent(&self, ids: &[String], parent: &SessionParent) {
        let any = {
            let mut inner = self.lock();
            let mut any = false;
            for id in ids {
                if let Some(t) = inner.threads.get_mut(id) {
                    t.info.launched_by = Some(parent.clone());
                    any = true;
                }
            }
            any
        };
        if any {
            self.save().await;
        }
    }

    pub fn sessions(&self) -> Vec<SessionInfo> {
        let now = now_ms();
        let inner = self.lock();
        inner
            .threads
            .values()
            .map(|t| {
                let mut info = t.info.clone();
                info.sandbox_problem.clone_from(&t.sandbox_problem);
                info.orchestration = t.orchestration().filter(|on| *on);
                info.permissions = Some(t.permission.shown(t.unchangeable().is_none()));
                info.account = Some(t.account.clone());
                info.codex_limits = inner.servers.get(&t.account).and_then(|s| s.limits.clone());
                info.tokens = t.usage.as_ref().and_then(ThreadUsage::tokens);
                info.token_hours = t.usage.as_ref().and_then(|u| u.hours(now));
                info.pending_inputs = (!t.queue.is_empty()).then_some(Int(t.queue.len() as i64));
                info.permission_requests =
                    (!t.pending.is_empty()).then(|| t.pending.values().map(|r| r.info.clone()).collect());
                // Oldest first: a command is listed once its turn has ended, a subagent once it has started.
                info.background = (!t.background.is_empty()).then(|| {
                    let mut tasks: Vec<BackgroundTask> = t.background.values().cloned().collect();
                    tasks.sort_by_key(|x| x.started_at.map(|at| at.0));
                    tasks
                });
                if t.hibernated.is_some() {
                    info.status = SessionStatus::Idle;
                    info.hibernation = Some(if t.waking {
                        SessionInfoHibernation::Resuming
                    } else {
                        SessionInfoHibernation::Hibernated
                    });
                    info.resume_error.clone_from(&t.resume_error);
                }
                info
            })
            .collect()
    }

    fn hold(self: &Arc<Self>) -> Hold {
        self.lock().holds += 1;
        Hold(self.clone())
    }

    /// Starts a thread in `cwd`: at `effort` and on `model` if given (refused when the thread's model does not offer the
    /// one, or Codex the other), and with the defaults of agent.defaults that Codex offers there. The others are left
    /// out, and the warning says why. `launched_by` is the session that started it, as its parent is remembered. A
    /// `chat` (chat.rs) has neither Gasho's rule (it has no tool to start a session with) nor the person's sandbox and
    /// approvals. It runs with `account`, else with the default. A subtask (StartOptions::subtask) has none of the
    /// person's defaults: without `effort`, it is at the level of its model's own.
    #[allow(clippy::too_many_arguments)]
    pub async fn launch(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<&AgentDefault>,
        launched_by: Option<SessionParent>,
        chat: bool,
        options: &StartOptions,
        account: Option<String>,
    ) -> Result<ThreadStarted, String> {
        let _hold = self.hold();
        let account = account.unwrap_or_else(|| (self.o.default_account)());
        let rpc = self.ensure(&account).await?;
        let defaults = defaults.filter(|_| options.subtask.is_none());
        // A model and an effort level asked for go before the default ones.
        let asked = model;
        let mut model = asked.or_else(|| defaults.and_then(|d| d.model.as_deref()));
        let mut default_effort = defaults.and_then(|d| d.effort.as_deref()).filter(|_| effort.is_none());
        let mut warning = None;
        let mut own_effort = None;
        // config/read is read once here; what else the thread starts with from the person's config takes this too.
        let config = read_config(&rpc, cwd).await;
        if effort.is_some() || model.is_some() || default_effort.is_some() {
            // Codex takes any word and fails the turn on one its model does not have: what it offers is read first.
            let offer = match &config {
                Ok(config) => list_models(&rpc).await.map(|models| (config, models)),
                Err(e) => Err(e.clone()),
            };
            match offer {
                Ok((config, models)) => {
                    if let Some(problem) =
                        asked.and_then(|m| model_problem("Codex", m, models.iter().map(|x| x.id.as_str())))
                    {
                        return Err(problem);
                    }
                    let configured = config.pointer("/config/model").and_then(Value::as_str);
                    (model, default_effort, warning) = usable(&models, configured, model, default_effort);
                    if let Some(problem) = effort.and_then(|e| effort_problem(&models, model, configured, e)) {
                        return Err(problem);
                    }
                    // Without a level, Codex would take the one of the person's config.
                    if options.subtask.is_some() {
                        let on = models.into_iter().find(|m| Some(m.id.as_str()) == model);
                        own_effort = on.and_then(|m| m.default_effort);
                    }
                }
                Err(e) if effort.is_some() || asked.is_some() => {
                    return Err(match asked {
                        Some(m) => format!("モデル「{m}」があるかを確かめられませんでした：{}", e.logged()),
                        None => e.logged(),
                    });
                }
                // The defaults go as they are, rather than a launch failing on them.
                Err(e) => log!("could not check the defaults of Codex {e}", e = e.logged()),
            }
        }
        // The rule, and the model and effort level: approvals and the sandbox are as the person set them up for Codex
        // (~/.codex/config.toml).
        let mut params = json!({ "cwd": cwd });
        if let Some(m) = model {
            params["model"] = json!(m);
        }
        if let Some(e) = effort.or(default_effort).or(own_effort.as_deref()) {
            params["config"] = json!({ "model_reasoning_effort": e });
        }
        // Gasho's MCP server and the rule on its tools: the thread keeps them.
        // A chat has the web only: no screen nor browser tools either.
        let mut tools = (self.o.mcp_tools)().asked(options);
        if chat {
            tools.browser = false;
            tools = tools.without_screen();
        }
        let mcp = self.server(tools, None);
        let tools = mcp.as_ref().map_or_else(Tools::default, |m| m.tools);
        let rule = if chat {
            crate::chat::codex_chat_params(&mut params);
            tools.any().then(|| tools.rule())
        } else {
            Some((self.o.instructions)(tools))
        };
        if let Some(sub) = &options.subtask {
            keep_to(sub, cwd, config.as_ref().map_err(RpcError::logged)?, &mut params).await;
        }
        if let Some(d) = rule.and_then(|rule| self.developer_instructions(cwd, &config, &rule)) {
            params["developerInstructions"] = json!(d);
        }
        if let Some(mcp) = &mcp {
            mcp.add_to_codex(&mut params);
        }
        let started = rpc.request("thread/start", params).await;
        let r = started.map_err(|e| e.at("thread/start"))?;
        let thread_id = self
            .adopt_keyed(
                mcp.as_ref(),
                &rpc,
                "thread/start",
                &r,
                cwd,
                name,
                true,
                ThreadUsage::started(),
                launched_by,
                chat,
                tools,
                options.subtask.clone(),
                Permission::default(),
                &account,
            )
            .await?;
        if options.gassho_mode {
            if let Some(t) = self.lock().threads.get_mut(&thread_id) {
                t.gassho_mode = true;
            }
            self.save().await;
        }
        Ok(ThreadStarted { thread_id, warning })
    }

    /// Copies the session `source` (thread/fork): a new session in its folder, with its conversation so far, named
    /// `name` here and in Codex, running with `account`, else with the source's. The session itself goes on as it was.
    pub async fn fork(self: &Arc<Self>, source: &str, name: &str, account: Option<String>) -> Result<String, String> {
        let Some((cwd, own)) = self
            .lock()
            .threads
            .get(source)
            .map(|t| (t.info.cwd.clone(), t.account.clone()))
        else {
            return Err(NO_SESSION.into());
        };
        let account = account.unwrap_or(own);
        let _hold = self.hold();
        let rpc = self.ensure(&account).await?;
        // Until the copy has the permissions of the thread: they are not changed meanwhile.
        let permitting = self.permitting(source);
        let unchanged = permitting.lock().await;
        // What the source had used when it was forked is carried over in the fork's total, and is not the fork's own.
        let usage = match self.lock().threads.get(source).and_then(|t| t.usage.as_ref()?.seen()) {
            Some(base) => ThreadUsage::from_base(base),
            None => ThreadUsage::awaiting(IndexMap::new()),
        };
        // A copy of a chat is a chat too; a copy of a thread with Gasho's MCP server has it too, as it has its rule.
        let chat = self.is_chat(source);
        let tools = self.tools_again(source);
        let mut params = json!({ "threadId": source, "excludeTurns": true });
        if chat {
            crate::chat::codex_chat_params(&mut params);
        }
        let subtask = self
            .keep_subtask(source, &rpc, &mut params)
            .await
            .map_err(|e| e.logged())?;
        let mcp = self.add_mcp(tools, None, &mut params);
        // As the conversation is when it is copied: the session may be switched before the copy is a session here.
        let telling = self.gassho_telling(source);
        let held = telling.lock().await;
        let (gassho_mode, gassho_told) = self
            .lock()
            .threads
            .get(source)
            .map(|t| (t.gassho_mode, t.gassho_told))
            .unwrap_or_default();
        let forked = rpc.request("thread/fork", params).await;
        drop(held);
        let r = match forked {
            Ok(r) => r,
            Err(e) if is_rpc_failure(&e, "no rollout found") => return Err(NOTHING_SAID.into()),
            Err(e) => return Err(e.at("thread/fork")),
        };
        let cwd = r.get("thread").and_then(|t| str_at(t, "cwd")).map_or(cwd, String::from);
        // What the person chose for the session goes for its copy, which is no session here before it has it.
        let permission = self.permission_of(source).copied();
        self.permit_fork(&rpc, &r, &permission).await?;
        drop(unchanged);
        let id = self
            .adopt_keyed(
                mcp.as_ref(),
                &rpc,
                "thread/fork",
                &r,
                &cwd,
                Some(name),
                true,
                usage,
                None,
                chat,
                tools,
                subtask,
                permission,
                &account,
            )
            .await?;
        let switched = {
            let mut inner = self.lock();
            let switched = inner
                .threads
                .get(source)
                .map_or_else(Switched::default, |t| t.orchestration);
            if let Some(t) = inner.threads.get_mut(&id) {
                t.orchestration = switched;
                t.gassho_mode = gassho_mode;
                t.gassho_told = gassho_told;
            }
            !switched.is_default() || gassho_mode || gassho_told
        };
        if switched {
            self.save().await;
            self.changed();
        }
        Ok(id)
    }

    /// Opens a thread that no session of Gasho has open again (thread/resume), as a session of Gasho in the folder it
    /// ran in. It may be one started outside Gasho. Its name is the thread's, else the start of its first message (in
    /// Gasho only, as a conversation of Claude Code opened again is named). One in a folder that `chat_folder` names is
    /// opened again as a chat (chat.rs): its folder is read first (thread/read), as the settings go with thread/resume.
    /// It runs with `account`, else with the default.
    pub async fn reopen(
        self: &Arc<Self>,
        thread_id: &str,
        chat_folder: &(dyn Fn(&str) -> bool + Sync),
        account: Option<String>,
    ) -> Result<String, String> {
        if self.has(thread_id) {
            return Ok(thread_id.into());
        }
        let _hold = self.hold();
        let account = account.unwrap_or_else(|| (self.o.default_account)());
        let rpc = self.ensure(&account).await?;
        let read = rpc.request("thread/read", json!({ "threadId": thread_id })).await;
        let chat = match &read {
            Ok(r) => r.get("thread").and_then(|t| str_at(t, "cwd")).is_some_and(chat_folder),
            Err(e) => {
                log!(
                    "could not read the folder of the thread {thread_id} {e}",
                    e = e.logged()
                );
                false
            }
        };
        let mut params = json!({ "threadId": thread_id, "excludeTurns": true });
        if chat {
            crate::chat::codex_chat_params(&mut params);
        }
        let r = match rpc.request("thread/resume", params).await {
            Ok(r) => r,
            Err(e) if is_rpc_failure(&e, "no rollout found") => return Err(crate::history::NO_RECORD.into()),
            Err(e) => return Err(e.at("thread/resume")),
        };
        let thread = r.get("thread").cloned().unwrap_or(Value::Null);
        let cwd = str_at(&thread, "cwd").unwrap_or_default().to_string();
        // A chat's thread whose folder could not be read first was opened with the person's settings: it is left.
        let unrestricted_chat = !chat && chat_folder(&cwd);
        if unrestricted_chat || !tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()) {
            if let Err(e) = rpc
                .request("thread/unsubscribe", json!({ "threadId": thread_id }))
                .await
            {
                log!("could not leave the thread {thread_id} {e}", e = e.logged());
            }
            if unrestricted_chat {
                return Err("チャットの会話を、チャットの設定で開けませんでした。もう一度試してください。".into());
            }
            return Err(format!("会話のフォルダーがありません：{cwd}"));
        }
        let name = crate::history::codex_conversation(&thread)
            .and_then(|c| c.title)
            .and_then(|t| crate::dialogs::title_name(&t));
        // What it used before it was opened again is in the days counted for it already, and in what it reports first.
        let usage = ThreadUsage::awaiting((self.o.counted_days)(thread_id));
        self.adopt(
            &rpc,
            "thread/resume",
            &r,
            &cwd,
            name.as_deref(),
            false,
            usage,
            None,
            chat,
            Tools::default(),
            None,
            Permission::default(),
            &account,
        )
        .await
    }

    /// A folder's past threads (see threads_listed), connecting to the app-server first.
    #[cfg(all(test, unix))]
    pub async fn past_threads(
        self: &Arc<Self>,
        folder: &str,
        subfolders: bool,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let rpc = self.ensure(&(self.o.default_account)()).await?;
        self.threads_listed(&rpc, folder, subfolders, limit).await
    }

    /// A folder's past threads (see threads_listed) for its past conversations, which do not wait on Codex for them:
    /// with the app-server connected, those it lists within `wait`; else (or later), those listed the last time, while
    /// they are listed again in the background. That starts the app-server, unless starting or reaching it failed in
    /// the last LIST_RETRY_AFTER, and leaves it after when no session of Codex uses it (see leave_if_unused). They are
    /// the default account's app-server's.
    pub async fn history(self: &Arc<Self>, folder: &str, subfolders: bool, limit: usize, wait: Duration) -> Vec<Value> {
        let key: ListKey = (folder.into(), subfolders);
        let account = (self.o.default_account)();
        let connected = self.lock().rpc_of(&account).is_some_and(|r| r.open());
        let listing = self.list_in_background(key.clone(), limit);
        if connected && let Ok(Some(threads)) = tokio::time::timeout(wait, listing).await {
            return self.not_open(&threads, limit);
        }
        let listed = self.lock().listed.get(&key).cloned().unwrap_or_default();
        self.not_open(&listed, limit)
    }

    fn not_open(&self, threads: &[Value], limit: usize) -> Vec<Value> {
        threads
            .iter()
            .filter(|t| str_at(t, "id").is_some_and(|id| !self.has(id)))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Lists a folder's past threads in a task of its own, unless that is under way: what it lists is kept for the
    /// next time.
    fn list_in_background(self: &Arc<Self>, key: ListKey, limit: usize) -> Listing {
        let mut inner = self.lock();
        if let Some(l) = inner.listing.get(&key) {
            return l.clone();
        }
        let me = self.clone();
        let k = key.clone();
        let task = tokio::spawn(async move {
            let listed = me.list_now(&k.0, k.1, limit).await;
            {
                let mut inner = me.lock();
                inner.listing.remove(&k);
                if let Some(l) = &listed {
                    inner.listed.insert(k, l.clone());
                }
            }
            me.leave_if_unused().await;
            listed
        });
        let listing: Listing = async move { task.await.ok().flatten() }.boxed().shared();
        inner.listing.insert(key, listing.clone());
        listing
    }

    async fn list_now(self: &Arc<Self>, folder: &str, subfolders: bool, limit: usize) -> Option<Vec<Value>> {
        let account = (self.o.default_account)();
        let connected = self.lock().rpc_of(&account).filter(|r| r.open());
        let rpc = match connected {
            Some(rpc) => rpc,
            None => {
                let failed = self.lock().list_failed_at;
                if failed.is_some_and(|at| now_ms() - at < LIST_RETRY_AFTER) {
                    return None;
                }
                match self.ensure(&account).await {
                    Ok(rpc) => rpc,
                    Err(e) => {
                        log!("cannot reach Codex's app-server to list its threads {e}");
                        self.lock().list_failed_at = Some(now_ms());
                        return None;
                    }
                }
            }
        };
        match self.threads_listed(&rpc, folder, subfolders, limit).await {
            Ok(threads) => Some(threads),
            Err(e) => {
                log!("could not list Codex's threads in {folder} {e}");
                None
            }
        }
    }

    /// Leaves the default account's app-server when no session of Codex uses it, and nothing else is under way that
    /// needs it; stops it too when gasho-daemon started it, as only Gasho would have.
    async fn leave_if_unused(self: &Arc<Self>) {
        let account = (self.o.default_account)();
        let (rpc, stopping) = {
            let mut inner = self.lock();
            let opening = inner.servers.get(&account).is_some_and(|s| s.opening.is_some());
            if inner.uses(&account) || !inner.listing.is_empty() || inner.holds > 0 || opening {
                return;
            }
            if inner.rpc_of(&account).is_none() {
                return;
            }
            let (rpc, stopping, _) = self.leave(&mut inner, &account);
            (rpc, stopping)
        };
        self.left(&account, rpc, stopping, "which no session of Codex uses")
            .await;
    }

    /// Stops the app-servers of the accounts other than the default that no session of Codex has run with for
    /// IDLE_STOP_MS (those gasho-daemon started; it leaves the others).
    pub async fn stop_idle(self: &Arc<Self>) {
        let default = (self.o.default_account)();
        let now = now_ms();
        let left: Vec<_> = {
            let mut inner = self.lock();
            let accounts: Vec<String> = inner.servers.keys().filter(|a| **a != default).cloned().collect();
            let mut left = Vec::new();
            for account in accounts {
                let used = inner.uses(&account) || inner.holds > 0;
                let s = inner.server(&account);
                // One that an earlier gasho-daemon started has no connection until a thread needs it.
                if used || s.opening.is_some() || (s.rpc.is_none() && !s.started_here) {
                    s.unused_since = None;
                    continue;
                }
                let since = *s.unused_since.get_or_insert(now);
                if now - since < IDLE_STOP_MS {
                    continue;
                }
                s.unused_since = None;
                let (rpc, stopping, _) = self.leave(&mut inner, &account);
                left.push((account, rpc, stopping));
            }
            left
        };
        for (account, rpc, stopping) in left {
            self.left(&account, rpc, stopping, "as no session of Codex runs with its account")
                .await;
        }
    }

    /// Leaves the app-server of an account that is being logged out (stopping it when gasho-daemon started it), while
    /// its folder is there to stop it with. Its sessions stop as if the connection had ended; move_account moves them
    /// to another account. Gives how many of their turns were under way.
    pub async fn stop_account(self: &Arc<Self>, account: &str) -> usize {
        let opening = self.lock().servers.get(account).and_then(|s| s.opening.clone());
        if let Some(o) = opening {
            let _ = o.await;
        }
        let (rpc, stopping, active) = {
            let mut inner = self.lock();
            if !inner.servers.contains_key(account) {
                return 0;
            }
            self.leave(&mut inner, account)
        };
        self.left(account, rpc, stopping, "as its account is logged out").await;
        self.changed();
        active
    }

    /// The sessions that ran with the account `from` run with `to` from now on: they are loaded into its app-server, as
    /// its connection opens or, when it is open already, here.
    pub async fn move_account(self: &Arc<Self>, from: &str, to: &str) {
        let (moved, connected) = {
            let mut inner = self.lock();
            // `from` may be `to` (a logout that failed): a connection open by now has loaded them as it opened.
            let rpc = inner.rpc_of(to).filter(|r| from != to && r.open());
            let mut moved = false;
            let mut threads = Vec::new();
            for t in inner.threads.values_mut().filter(|t| t.account == from) {
                t.account = to.into();
                moved = true;
                if rpc.is_some() && t.needs_connection() {
                    if t.hibernated.is_some() {
                        t.waking = true;
                    }
                    threads.push((t.info.session_id.clone(), t.serial));
                }
            }
            (moved, rpc.map(|rpc| (rpc, threads)))
        };
        if !moved {
            return;
        }
        self.save().await;
        self.changed();
        if let Some((rpc, threads)) = connected {
            for (id, serial) in threads {
                tokio::spawn(self.resume(rpc.clone(), id, serial));
            }
            return;
        }
        let needed = self
            .lock()
            .threads
            .values()
            .any(|t| t.account == to && t.needs_connection());
        if needed {
            self.connect_in_background(to);
        }
    }

    /// Leaves the app-servers as gasho-daemon ends: they run on, with their turns, for the gasho-daemon that starts next.
    pub async fn detach_all(&self) {
        let (left, any) = {
            let mut inner = self.lock();
            let left: Vec<_> = inner.servers.values_mut().filter_map(|s| s.rpc.take()).collect();
            (left, !inner.threads.is_empty())
        };
        for rpc in left {
            rpc.close();
        }
        // What the browsers were told of the turns under way, and what those that end with the connection would still
        // save: nothing is written after this, over what the next gasho-daemon writes.
        if any && let Err(e) = self.write(None, true).await {
            log!("could not save {} {e}", self.o.file.display());
        }
    }

    /// Leaves the app-server of `account` (see left, which finishes it): the threads that run with it are as on a
    /// connection that ended, and one whose turn was under way is told, once loaded again, that it stopped for a
    /// switch (`switched`). Gives the connection, the stopping of the app-server when gasho-daemon started it, and how
    /// many turns were under way (a hibernated thread has none).
    fn leave(&self, inner: &mut Inner, account: &str) -> (Option<Arc<CodexRpc>>, Option<Stopping>, usize) {
        let Inner { threads, switched, .. } = inner;
        let mut active = 0;
        for t in threads.values_mut().filter(|t| t.account == account) {
            if t.hibernated.is_some() {
                t.waking = false;
                continue;
            }
            if t.active() {
                active += 1;
                switched.insert(t.info.session_id.clone());
            }
            t.was_active |= t.active();
            t.info.status = SessionStatus::Unknown;
            t.pending.clear();
            t.turn_id = None;
            t.stop_resume_retry();
            t.forget_sandbox_check();
        }
        let s = inner.server(account);
        let rpc = s.rpc.take();
        let stopping = std::mem::take(&mut s.started_here).then(|| {
            let stop = (self.o.stop_server)(account).shared();
            s.stopping = Some(stop.clone());
            stop
        });
        (rpc, stopping, active)
    }

    /// Closes the connection that `leave` took, and waits for the app-server to stop.
    async fn left(&self, account: &str, rpc: Option<Arc<CodexRpc>>, stopping: Option<Stopping>, why: &str) {
        if let Some(rpc) = rpc {
            rpc.close();
        }
        if let Some(stop) = stopping {
            log!("stopping the app-server of Codex's account {account}, {why}");
            stop.await;
            self.lock().server(account).stopping = None;
        }
    }

    /// The threads Codex keeps in `folder` (with `subfolders`, also in the folders inside it) that no session of Gasho
    /// has open, the last used first: at most `limit`, out of the latest that thread/list gives. Those of the folder
    /// alone are asked for by it; with the folders inside it, all are read and picked out here.
    async fn threads_listed(
        self: &Arc<Self>,
        rpc: &Arc<CodexRpc>,
        folder: &str,
        subfolders: bool,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let mut read = 0;
        let mut cursor: Option<String> = None;
        while out.len() < limit && read < MAX_THREADS_READ {
            let mut params = json!({ "sortKey": "updated_at", "limit": THREADS_PAGE });
            if !subfolders {
                params["cwd"] = json!(folder);
            }
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let r = rpc.request("thread/list", params).await.map_err(|e| e.logged())?;
            let page = r.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            read += page.len();
            for thread in page {
                let open = str_at(&thread, "id").is_none_or(|id| self.has(id));
                let inside =
                    str_at(&thread, "cwd").is_some_and(|cwd| crate::history::in_folder(cwd, folder, subfolders));
                if !open && inside && out.len() < limit {
                    out.push(thread);
                }
            }
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Adds the thread that `answer` (of `method`) gives to Gasho's sessions, in `cwd`, named `name` (in Codex too
    /// when `tell_codex`), counting its tokens from `usage`, with `launched_by` as its parent; a chat when `chat`, with
    /// Gasho's MCP server with `tools`. What the person chose in `permission`, it has been given already (permit_fork).
    /// It runs with `account`, whose app-server `rpc` is.
    #[allow(clippy::too_many_arguments)]
    async fn adopt(
        self: &Arc<Self>,
        rpc: &Arc<CodexRpc>,
        method: &str,
        answer: &Value,
        cwd: &str,
        name: Option<&str>,
        tell_codex: bool,
        usage: ThreadUsage,
        launched_by: Option<SessionParent>,
        chat: bool,
        tools: Tools,
        subtask: Option<Subtask>,
        permission: Permission,
        account: &str,
    ) -> Result<String, String> {
        let thread = answer.get("thread").cloned().unwrap_or(Value::Null);
        let Some(thread_id) = str_at(&thread, "id").map(String::from) else {
            return Err(format!("Codex が {method} に正しく答えませんでした。"));
        };
        let serial = {
            let mut inner = self.lock();
            let serial = add(
                &mut inner,
                &thread_id,
                cwd,
                name.map(String::from),
                Some(now_ms()),
                account,
            );
            if let Some(t) = inner.thread(&thread_id, serial) {
                // Only a thread started here without a name is named after its first message; one forked or opened
                // again has had its first message already.
                t.auto_name = method == "thread/start" && name.is_none_or(str::is_empty);
                t.permission = permission;
                t.apply_thread(&thread, answer);
                if let Some(preset) = t.permission.chosen() {
                    t.permit(preset);
                }
                t.permitted = true;
                t.info.launched_by = launched_by;
                t.info.profile = chat.then_some(SessionProfile::Chat);
                t.tools = tools;
                t.subtask = subtask;
                t.usage = Some(usage);
            }
            serial
        };
        if tell_codex
            && let Some(name) = name.filter(|n| !n.is_empty())
            && let Err(e) = rpc
                .request("thread/name/set", json!({ "threadId": thread_id, "name": name }))
                .await
        {
            log!("could not name the thread {thread_id} {e}", e = e.logged());
        }
        self.describe(&thread_id, serial).await;
        self.save().await;
        self.changed();
        self.schedule_sandbox_probe(rpc, &thread_id, serial);
        Ok(thread_id)
    }

    /// Probes the thread's sandbox anew without waiting for it: a command that does nothing is run in it
    /// (command/exec), and why it did not start, if so, shows with the thread. What an earlier probe tells is left out
    /// from here on. A thread without a sandbox to probe shows no problem.
    fn schedule_sandbox_probe(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) {
        let (cleared, asked) = {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else { return };
            match t.sandbox_to_probe().filter(|_| self.o.probe_sandbox).cloned() {
                Some(policy) => {
                    t.sandbox_check_gen += 1;
                    (false, Some((t.sandbox_check_gen, policy, t.info.cwd.clone())))
                }
                None => (t.forget_sandbox_check(), None),
            }
        };
        if cleared {
            self.changed();
        }
        let Some((check, policy, cwd)) = asked else { return };
        let (me, rpc, id) = (self.clone(), rpc.clone(), id.to_string());
        tokio::spawn(async move {
            let params = json!({
                "command": ["/bin/true"], "cwd": cwd, "sandboxPolicy": policy,
                "timeoutMs": codex_sandbox::PROBE_TIMEOUT.as_millis() as u64,
                "outputBytesCap": codex_sandbox::PROBE_OUTPUT_CAP,
            });
            let answer = rpc
                .request_with_timeout("command/exec", params, me.o.sandbox_probe_timeout)
                .await;
            let probed = match &answer {
                Ok(r) => r
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .and_then(|c| i32::try_from(c).ok())
                    .map_or(Probed::Unknown, |code| {
                        Probed::of(code, str_at(r, "stderr").unwrap_or_default())
                    }),
                Err(e) => {
                    log!("could not probe the sandbox of Codex's thread {id} {e}", e = e.logged());
                    Probed::Unknown
                }
            };
            let changed = me
                .lock()
                .thread(&id, serial)
                .filter(|t| t.sandbox_check_gen == check && t.sandbox_to_probe().is_some())
                .is_some_and(|t| probed.take_into(&id, &mut t.sandbox_problem));
            if changed {
                me.changed();
            }
        });
    }

    /// The tools of Gasho's MCP server the thread was started with.
    fn tools_of(&self, session_id: &str) -> Tools {
        self.lock()
            .threads
            .get(session_id)
            .map_or_else(Tools::default, |t| t.tools)
    }

    /// The tools a thread is given when it starts again (resumed, forked): its own, with the screen tools as a thread
    /// started now has them (unless it was started without them, or is a chat).
    fn tools_again(&self, session_id: &str) -> Tools {
        let tools = self.tools_of(session_id).again((self.o.mcp_tools)());
        if self.is_chat(session_id) {
            tools.without_screen()
        } else {
            tools
        }
    }

    /// What the thread is kept to, as a subtask that another session gave.
    pub fn subtask(&self, session_id: &str) -> Option<Subtask> {
        self.lock().threads.get(session_id)?.subtask.clone()
    }

    /// Whether the thread's last turn stopped at a usage limit.
    pub fn stopped_at_limit(&self, session_id: &str) -> bool {
        self.lock().threads.get(session_id).is_some_and(|t| t.spent)
    }

    /// How far the thread goes without asking the person, as Codex last told.
    pub fn access(&self, session_id: &str) -> Access {
        self.lock().threads.get(session_id).map_or(Access::Read, |t| t.access)
    }

    /// Gives the params of thread/resume or thread/fork what the thread `id` is kept to, if it is a subtask, which it
    /// would lose; that.
    async fn keep_subtask(&self, id: &str, rpc: &CodexRpc, params: &mut Value) -> Result<Option<Subtask>, RpcError> {
        let Some((sub, cwd)) = self
            .lock()
            .threads
            .get(id)
            .and_then(|t| Some((t.subtask.clone()?, t.info.cwd.clone())))
        else {
            return Ok(None);
        };
        keep_to(&sub, &cwd, &read_config(rpc, &cwd).await?, params).await;
        Ok(Some(sub))
    }

    /// Gasho's MCP server for a start of a thread with `tools` (`session`: its id, when it is known).
    fn server(&self, tools: Tools, session: Option<&str>) -> Option<GashoMcp> {
        self.o
            .mcp
            .as_ref()?
            .for_start(tools, self.o.screen_keys.as_deref(), session)
    }

    /// Gives the params of thread/resume or thread/fork Gasho's MCP server, with the tools of the thread; the server.
    fn add_mcp(&self, tools: Tools, session: Option<&str>, params: &mut Value) -> Option<GashoMcp> {
        let mcp = self.server(tools, session)?;
        mcp.add_to_codex(params);
        Some(mcp)
    }

    /// adopt, then the key of the screen tools of `mcp` bound to the thread.
    #[allow(clippy::too_many_arguments)]
    async fn adopt_keyed(
        self: &Arc<Self>,
        mcp: Option<&GashoMcp>,
        rpc: &Arc<CodexRpc>,
        method: &str,
        answer: &Value,
        cwd: &str,
        name: Option<&str>,
        tell_codex: bool,
        usage: ThreadUsage,
        launched_by: Option<SessionParent>,
        chat: bool,
        tools: Tools,
        subtask: Option<Subtask>,
        permission: Permission,
        account: &str,
    ) -> Result<String, String> {
        let id = self
            .adopt(
                rpc,
                method,
                answer,
                cwd,
                name,
                tell_codex,
                usage,
                launched_by,
                chat,
                tools,
                subtask,
                permission,
                account,
            )
            .await?;
        if let (Some(key), Some(keys)) = (mcp.and_then(GashoMcp::key), &self.o.screen_keys) {
            keys.bind(key, &id);
        }
        Ok(id)
    }

    /// The developer instructions a thread in `cwd` starts with: the person's own (`developer_instructions` of their
    /// config, which the thread's would replace) and then `rule`. None when their config cannot be read: the thread
    /// then starts without the rule rather than without theirs.
    fn developer_instructions(&self, cwd: &str, config: &Result<Value, RpcError>, rule: &str) -> Option<String> {
        match config {
            Ok(r) => match r.pointer("/config/developer_instructions").and_then(Value::as_str) {
                Some(own) if !own.trim().is_empty() => Some(format!("{own}\n\n{rule}")),
                _ => Some(rule.to_string()),
            },
            Err(e) => {
                log!(
                    "could not read Codex's config for {cwd}, so its thread starts without Gasho's rule {e}",
                    e = e.logged()
                );
                None
            }
        }
    }

    /// An input, with its images, which switches the thread to its `model` and `effort` (one of Codex's models, and one
    /// of its effort levels) for its turn and the next ones. A text that starts with "!" is a command for the shell only
    /// when `input.shell` says it was typed in Gasho's screen; from elsewhere (`gasho-daemon session send`, `session
    /// launch --prompt`) it goes to the model as it is. The shell runs outside Codex's sandbox and approvals, so only the
    /// person at the screen may ask for it; a model inside the sandbox can reach the control socket. A chat runs no
    /// command for the shell: its text goes to the model. What else it switches (Fast, Plan, a goal, the orchestration
    /// tools) and Codex refuses is left as it was, and said so: the text goes.
    pub async fn input(self: &Arc<Self>, session_id: &str, mut input: CodexInput) -> CommandResult {
        let mut left = Left::new();
        let (serial, first, asleep) = {
            let mut inner = self.lock();
            let Inner { threads, models, .. } = &mut *inner;
            let Some(t) = threads.get_mut(session_id) else {
                return error(NO_SESSION);
            };
            if let Some(e) = switch_problem(models.as_deref(), t, input.model.as_deref(), input.effort.as_deref()) {
                return error(e);
            }
            if t.info.profile.is_some() {
                input.shell = false;
            }
            if input.fast == Some(true)
                && let Some(why) = without_fast(models.as_deref(), t, input.model.as_deref())
            {
                input.fast = None;
                left.push((SwitchField::Fast, why));
            }
            if t.tools.orchestration {
                // Whether its calls are answered is Gasho's to say, also in the turn going on.
                if let Some(on) = input.orchestration.take() {
                    t.orchestration.set(on);
                }
            } else if input.orchestration == Some(false) {
                input.orchestration = None;
                for q in &mut t.queue {
                    q.orchestration = None;
                }
            }
            t.queue.push_back(input);
            (t.serial, t.queue.len() == 1, t.hibernated.is_some())
        };
        // Sending it can wait long (for the turn going on, or for the thread to be loaded again).
        self.save().await;
        if asleep {
            self.wake(session_id);
            let r = CommandResult {
                queued: Some(true),
                ..result(true)
            };
            return without(r, left);
        }
        if first {
            let sent = self.flush(session_id.into(), serial).await;
            if let Some(e) = sent.refused {
                return error(e);
            }
            left.extend(sent.left);
        } else {
            self.flush_in_background(session_id.into(), serial);
        }
        self.changed();
        let queued = self
            .lock()
            .thread(session_id, serial)
            .is_some_and(|t| !t.queue.is_empty());
        let r = CommandResult {
            queued: Some(queued),
            ..result(true)
        };
        without(r, left)
    }

    /// The models Codex offers to switch to, once read.
    pub fn models(&self) -> Option<Vec<AgentModel>> {
        self.lock().models.clone()
    }

    /// What "/" offers in a session (session.skills): compacting it, and Codex's skills for its folder.
    pub async fn skills(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let Some((cwd, account)) = self
            .lock()
            .threads
            .get(session_id)
            .map(|t| (t.info.cwd.clone(), t.account.clone()))
        else {
            return error(NO_SESSION);
        };
        let listed = async {
            let rpc = self.ensure(&account).await?;
            rpc.request("skills/list", json!({ "cwds": [cwd] }))
                .await
                .map_err(|e| e.logged())
        };
        match listed.await {
            Ok(listed) => CommandResult {
                skills: Some(skills_of(&listed)),
                ..result(true)
            },
            Err(e) => {
                log!("could not list Codex's skills for {session_id} {e}");
                error(e)
            }
        }
    }

    pub async fn interrupt(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let (serial, rpc, turn) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            if t.hibernated.is_some() {
                return error(NOT_WORKING);
            }
            (t.serial, inner.rpc_of(&t.account), t.turn_id.clone())
        };
        let Some(rpc) = rpc else {
            return error("Codex とつながっていません。");
        };
        let turn = match turn {
            Some(t) => Some(t),
            None => match active_turn(&rpc, session_id).await {
                Ok(turn) => {
                    if let Some(t) = self.lock().thread(session_id, serial) {
                        t.turn_id.clone_from(&turn);
                    }
                    turn
                }
                Err(e) => {
                    log!("session.interrupt failed {e}", e = e.logged());
                    return error(e.to_string());
                }
            },
        };
        let Some(turn) = turn else {
            // Busy with no turn: a command for the shell or a compaction that Codex took without starting one.
            self.read_status(&rpc, session_id, serial).await;
            return error(NOT_WORKING);
        };
        if let Err(e) = rpc
            .request("turn/interrupt", json!({ "threadId": session_id, "turnId": turn }))
            .await
        {
            log!("session.interrupt failed {e}", e = e.logged());
            return error(e.to_string());
        }
        result(true)
    }

    /// Stops work running in the background (session.stopTask): the task `task_id`, or else all of it. A subagent's
    /// turn is interrupted. Codex's app-server stops a command running in the background only by its experimental
    /// API, which Gasho does not use: those are left running, and said to be.
    pub async fn stop_task(self: &Arc<Self>, session_id: &str, task_id: Option<&str>) -> CommandResult {
        let (rpc, tasks) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            let tasks: Vec<BackgroundTask> = match task_id {
                Some(id) => match t.background.get(id) {
                    Some(task) => vec![task.clone()],
                    None => return error(TASK_ENDED),
                },
                None => t.background.values().cloned().collect(),
            };
            (inner.rpc_of(&t.account), tasks)
        };
        let (agents, shells): (Vec<_>, Vec<_>) = tasks.into_iter().partition(|x| x.kind == BackgroundTaskKind::Agent);
        if agents.is_empty() {
            return if shells.is_empty() {
                result(true)
            } else {
                error(NO_STOP_SHELL)
            };
        }
        let Some(rpc) = rpc else {
            return error("Codex とつながっていません。");
        };
        for agent in &agents {
            let known = self.lock().agents.get(&agent.id).and_then(|a| a.turn.clone());
            let turn = match known {
                Some(turn) => Some(turn),
                None => match active_turn(&rpc, &agent.id).await {
                    Ok(turn) => turn,
                    Err(e) => return error(e.to_string()),
                },
            };
            let Some(turn) = turn else {
                // It does not work: it ended while it was not heard.
                if let Some(t) = self.lock().threads.get_mut(session_id) {
                    t.background.shift_remove(&agent.id);
                }
                self.changed();
                continue;
            };
            if let Err(e) = rpc
                .request("turn/interrupt", json!({ "threadId": agent.id, "turnId": turn }))
                .await
            {
                log!("session.stopTask failed {e}", e = e.logged());
                return error(e.to_string());
            }
        }
        CommandResult {
            warning: (!shells.is_empty()).then(|| NO_STOP_SHELL.to_string()),
            ..result(true)
        }
    }

    pub async fn rename(self: &Arc<Self>, session_id: &str, name: &str) -> CommandResult {
        let Some((serial, account)) = self
            .lock()
            .threads
            .get(session_id)
            .map(|t| (t.serial, t.account.clone()))
        else {
            return error(NO_SESSION);
        };
        let done = async {
            let rpc = self.ensure(&account).await?;
            rpc.request("thread/name/set", json!({ "threadId": session_id, "name": name }))
                .await
                .map_err(|e| e.logged())
        };
        if let Err(e) = done.await {
            log!("session.rename failed {e}");
            return error(e);
        }
        if let Some(t) = self.lock().thread(session_id, serial) {
            t.set_name(Some(name.into()));
            t.auto_name = false;
        }
        self.save().await;
        self.changed();
        result(true)
    }

    /// Takes a session away from Gasho. Its conversation stays with Codex (`codex resume` opens it).
    pub async fn remove(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let (serial, rpc, turn, active) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            (t.serial, inner.rpc_of(&t.account), t.turn_id.clone(), t.active())
        };
        if let Some(rpc) = rpc {
            let turn = match turn {
                Some(t) => Some(t),
                None if active => active_turn(&rpc, session_id).await.ok().flatten(),
                None => None,
            };
            if let Some(turn) = turn
                && let Err(e) = rpc
                    .request("turn/interrupt", json!({ "threadId": session_id, "turnId": turn }))
                    .await
            {
                log!("could not stop the turn of {session_id} {e}", e = e.logged());
            }
            if let Err(e) = rpc
                .request("thread/unsubscribe", json!({ "threadId": session_id }))
                .await
            {
                log!("could not leave the thread {session_id} {e}", e = e.logged());
            }
        }
        self.forget(session_id, serial, "removed").await;
        result(true)
    }

    /// Answers a request of the session; returns why it cannot be answered.
    pub fn answer(
        &self,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<&[QuestionAnswer]>,
    ) -> Option<String> {
        {
            let mut inner = self.lock();
            let rpc = inner.threads.get(session_id).and_then(|t| inner.rpc_of(&t.account));
            let Some(t) = inner.threads.get_mut(session_id) else {
                return Some("この確認は、すでに答えが出ています。".into());
            };
            let Some(r) = t.pending.get(permission_id) else {
                return Some("この確認は、すでに答えが出ています。".into());
            };
            let Some(rpc) = rpc else {
                return Some("Codex とつながっていません。つながり直してから、もう一度答えてください。".into());
            };
            match reply_of(r, decision, answers) {
                Ok(reply) => rpc.respond(&r.id, reply),
                Err(e) => return Some(e),
            }
            t.pending.shift_remove(permission_id);
        }
        self.changed();
        None
    }

    /// A page of a session's conversation: its entries, where it starts, how many there are, and why it could not be
    /// read.
    pub async fn page(
        self: &Arc<Self>,
        session_id: &str,
        before: Option<i64>,
        limit: i64,
    ) -> (Vec<TranscriptEntry>, i64, i64, Option<String>) {
        let Some((serial, account)) = self
            .lock()
            .threads
            .get(session_id)
            .map(|t| (t.serial, t.account.clone()))
        else {
            return (Vec::new(), 0, 0, Some("session not found".into()));
        };
        let read = async {
            self.ensure(&account).await?;
            self.read_once(session_id, serial).await
        };
        if let Err(e) = read.await {
            return (Vec::new(), 0, 0, Some(shown(&e)));
        }
        let mut inner = self.lock();
        let Some(t) = inner.thread(session_id, serial) else {
            return (Vec::new(), 0, 0, None);
        };
        let entries = t.transcript.as_ref().map_or(&[][..], |k| &k.entries[..]);
        let total = entries.len() as i64;
        let end = before.unwrap_or(total).clamp(0, total);
        let start = (end - limit).max(0);
        let mut page = entries
            .get(start as usize..end as usize)
            .map(<[TranscriptEntry]>::to_vec)
            .unwrap_or_default();
        let placed = t.cards.placed(&page);
        drop(inner);
        placed.attach(&mut page);
        (page, start, total, None)
    }

    /// The turns of a thread's conversation (session-paging), read first if it has not been: None when it cannot be.
    pub async fn turns(self: &Arc<Self>, session_id: &str) -> Option<Vec<TranscriptTurn>> {
        let (serial, account) = self
            .lock()
            .threads
            .get(session_id)
            .map(|t| (t.serial, t.account.clone()))?;
        self.ensure(&account).await.ok()?;
        self.read_once(session_id, serial).await.ok()?;
        self.known_turns(session_id)
    }

    /// The turns of a thread's conversation as read so far (after a page): None until it has been read.
    pub fn known_turns(&self, session_id: &str) -> Option<Vec<TranscriptTurn>> {
        let inner = self.lock();
        let k = inner.threads.get(session_id)?.transcript.as_ref()?;
        Some(turns_of(&k.entries))
    }

    /// The inputs waiting for a thread that may still be cancelled, the next one first: not one being sent, nor one
    /// that Codex may have taken (`recheck`).
    pub fn waiting(&self, session_id: &str) -> Vec<CodexInput> {
        let inner = self.lock();
        let Some(t) = inner.threads.get(session_id) else {
            return Vec::new();
        };
        t.queue
            .iter()
            .enumerate()
            .filter(|(i, q)| !(*i == 0 && t.sending) && q.typing_at.is_none() && !q.recheck)
            .map(|(_, q)| q.clone())
            .collect()
    }

    /// Takes an input waiting off a thread's queue (session.cancelInput); false when it is not waiting there, or no
    /// longer may be taken (see waiting).
    pub async fn cancel_input(self: &Arc<Self>, session_id: &str, input_id: &str) -> bool {
        let taken = {
            let mut inner = self.lock();
            let Some(t) = inner.threads.get_mut(session_id) else {
                return false;
            };
            let sending = t.sending;
            let at = t.queue.iter().enumerate().position(|(i, q)| {
                q.id.as_deref() == Some(input_id) && !(i == 0 && sending) && q.typing_at.is_none() && !q.recheck
            });
            at.and_then(|i| t.queue.remove(i)).is_some()
        };
        if taken {
            self.save().await;
            self.changed();
        }
        taken
    }

    /// Reads again what is known of the sessions' folders.
    pub async fn refresh_details(self: &Arc<Self>) {
        let threads: Vec<(String, u64)> = self
            .lock()
            .threads
            .values()
            .map(|t| (t.info.session_id.clone(), t.serial))
            .collect();
        let mut changed = false;
        for (id, serial) in threads {
            changed |= self.describe(&id, serial).await;
        }
        if changed {
            self.changed();
        }
    }

    // ---- hibernating ----

    /// Leaves the threads that nobody has used for `after_ms`, so that the app-server unloads them (it does once no
    /// client follows a thread, after `thread_unload_delay_secs`). Their conversations stay with Codex and can be read;
    /// an input loads them again (wake).
    pub async fn hibernate_idle(self: &Arc<Self>, after_ms: i64) {
        let now = now_ms();
        let ready = {
            let mut inner = self.lock();
            let open: HashMap<String, Arc<CodexRpc>> = inner
                .servers
                .iter()
                .filter_map(|(a, s)| Some((a.clone(), s.rpc.clone().filter(|r| r.open())?)))
                .collect();
            let ready: Vec<(String, u64, Arc<CodexRpc>)> = inner
                .threads
                .values_mut()
                .filter(|t| t.may_hibernate(now, after_ms))
                .filter_map(|t| {
                    let rpc = open.get(&t.account)?.clone();
                    t.hibernated = Some(now);
                    t.permitted = false;
                    t.forget_sandbox_check();
                    t.leaving = true;
                    Some((t.info.session_id.clone(), t.serial, rpc))
                })
                .collect();
            ready
        };
        if ready.is_empty() {
            return;
        }
        self.changed();
        for (id, serial, rpc) in ready {
            if let Err(e) = rpc.request("thread/unsubscribe", json!({ "threadId": id })).await {
                log!("could not leave the thread {id} {e}", e = e.logged());
            }
            log!("hibernated Codex's thread {id}");
            // An input that came meanwhile waited for this.
            let wake = self.lock().thread(&id, serial).is_some_and(|t| {
                t.leaving = false;
                t.waking || !t.queue.is_empty()
            });
            if wake {
                self.wake_now(id, serial);
            }
        }
        self.save().await;
        self.changed();
    }

    /// `session.wake`, or an input to a hibernated thread: loads it again, once however often it is asked for.
    pub fn wake(self: &Arc<Self>, session_id: &str) {
        let serial = {
            let mut inner = self.lock();
            let Some(t) = inner.threads.get_mut(session_id) else {
                return;
            };
            if t.hibernated.is_none() || t.waking {
                return;
            }
            t.waking = true;
            t.resume_error = None;
            // Once it has been left (hibernate_idle).
            if t.leaving {
                return;
            }
            t.serial
        };
        self.changed();
        self.wake_now(session_id.into(), serial);
    }

    fn wake_now(self: &Arc<Self>, id: String, serial: u64) {
        let Some(account) = self.lock().thread(&id, serial).map(|t| {
            t.waking = true;
            t.account.clone()
        }) else {
            return;
        };
        self.changed();
        let me = self.clone();
        tokio::spawn(async move {
            let rpc = match me.ensure(&account).await {
                Ok(rpc) => rpc,
                Err(e) => {
                    log!("could not load the thread {id} {e}");
                    me.wake_failed(&id, serial, &shown(&e));
                    return;
                }
            };
            // The connection opened just now may have loaded it already.
            let still = me
                .lock()
                .thread(&id, serial)
                .is_some_and(|t| t.hibernated.is_some() && t.waking);
            if still {
                me.resume(rpc, id, serial).await;
            }
        });
    }

    /// The thread stays hibernated and keeps the inputs sent to it; the screen says why, and can try again.
    fn wake_failed(&self, id: &str, serial: u64, e: &str) {
        if let Some(t) = self.lock().thread(id, serial) {
            t.waking = false;
            t.resume_error = Some(format!("Codex のスレッドを読み込み直せませんでした：{e}"));
        }
        self.changed();
    }

    // ---- the connection ----

    /// The connection to the app-server of `account`, opened (and the app-server started) if need be; or why there is
    /// none, as a line of the log has it (`util::aside`).
    async fn ensure(self: &Arc<Self>, account: &str) -> Result<Arc<CodexRpc>, String> {
        let opening = {
            let mut inner = self.lock();
            let s = inner.server(account);
            if let Some(rpc) = s.rpc.as_ref().filter(|r| r.open()) {
                return Ok(rpc.clone());
            }
            match &s.opening {
                Some(o) => o.clone(),
                None => {
                    let me = self.clone();
                    let a = account.to_string();
                    let o: Opening = async move {
                        let r = me.open(a.clone()).await;
                        me.lock().server(&a).opening = None;
                        r
                    }
                    .boxed()
                    .shared();
                    s.opening = Some(o.clone());
                    o
                }
            }
        };
        opening.await
    }

    fn open(self: &Arc<Self>, account: String) -> BoxFuture<'static, Result<Arc<CodexRpc>, String>> {
        let me = self.clone();
        Box::pin(async move {
            let stopping = me.lock().server(&account).stopping.clone();
            if let Some(stopping) = stopping {
                stopping.await;
            }
            let (connection, had_limits) = {
                let mut inner = me.lock();
                inner.connection += 1;
                let connection = inner.connection;
                let s = inner.server(&account);
                s.connection = connection;
                s.limits_updated = false;
                (connection, s.limits.take().is_some())
            };
            if had_limits {
                me.changed();
            }
            let server = (me.o.start_server)(&account).await?;
            if server.started {
                me.lock().server(&account).started_here = true;
            }
            let socket = server.socket;
            // Until it is connected there are no threads loaded in it for it to say anything about.
            let connected = Arc::new(AtomicBool::new(false));
            let handler: Handler = {
                let weak = Arc::downgrade(&me);
                let connected = connected.clone();
                Arc::new(move |rpc: &Arc<CodexRpc>, incoming| {
                    let Some(me) = weak.upgrade() else { return };
                    match incoming {
                        Incoming::Notification { method, params } if method == "account/rateLimits/updated" => {
                            me.take_updated_limits(connection, params.get("rateLimits"))
                        }
                        Incoming::Notification { method, params } => me.on_notification(rpc, &method, &params),
                        Incoming::Request { id, method, params } => {
                            if connected.load(Ordering::SeqCst) {
                                me.on_request(rpc, &id, &method, &params);
                            }
                        }
                        Incoming::Closed => {
                            if connected.load(Ordering::SeqCst) {
                                me.on_closed(rpc);
                            }
                        }
                    }
                })
            };
            let rpc = CodexRpc::connect(&socket, &me.o.version, handler).await?;
            connected.store(true, Ordering::SeqCst);
            if !rpc.open() {
                return Err("Codex との接続が切れました。".into());
            }
            // Codex reads them from OpenAI's servers: the threads load meanwhile.
            tokio::spawn(me.clone().read_limits(rpc.clone(), connection));
            // A hibernated thread stays unloaded, unless an input waits for it.
            let threads: Vec<(String, u64)> = {
                let mut inner = me.lock();
                let s = inner.server(&account);
                s.rpc = Some(rpc.clone());
                s.retry_ms = RETRY_MIN;
                if account == (me.o.default_account)() {
                    inner.list_failed_at = None;
                }
                inner
                    .threads
                    .values_mut()
                    .filter(|t| t.account == account && t.needs_connection())
                    .map(|t| {
                        if t.hibernated.is_some() {
                            t.waking = true;
                        }
                        (t.info.session_id.clone(), t.serial)
                    })
                    .collect()
            };
            join_all(
                threads
                    .into_iter()
                    .map(|(id, serial)| me.resume(rpc.clone(), id, serial)),
            )
            .await;
            // A retry that came while the threads were loading found this connection still opening, and left it at that.
            if !rpc.open() {
                me.retry_later(&account);
            }
            me.changed();
            {
                let (me, rpc) = (me.clone(), rpc.clone());
                tokio::spawn(async move { me.read_models(&rpc).await });
            }
            Ok(rpc)
        })
    }

    /// Reads the models Codex offers (model/list, as its own picker lists them), and tells when they changed. A
    /// Codex without model/list offers none.
    async fn read_models(&self, rpc: &CodexRpc) {
        let models: Vec<AgentModel> = match list_models(rpc).await {
            Ok(models) => models.iter().map(CodexModel::agent_model).collect(),
            Err(e) => {
                log!("could not read the models of Codex {e}", e = e.logged());
                return;
            }
        };
        let models = (!models.is_empty()).then_some(models);
        let changed = {
            let mut inner = self.lock();
            let changed = inner.models != models;
            inner.models = models;
            changed
        };
        if changed {
            (self.o.models_changed)();
        }
    }

    /// Reads the models Codex offers before any session of it has run, over the default account's app-server, which is
    /// left again (see leave_if_unused).
    pub async fn read_models_now(self: &Arc<Self>) -> Result<(), String> {
        let hold = self.hold();
        let connected = self.ensure(&(self.o.default_account)()).await;
        if let Ok(rpc) = &connected {
            self.read_models(rpc).await;
        }
        drop(hold);
        self.leave_if_unused().await;
        connected.map(|_| ())
    }

    fn connect_in_background(self: &Arc<Self>, account: &str) {
        let me = self.clone();
        let account = account.to_string();
        tokio::spawn(async move {
            if let Err(e) = me.ensure(&account).await {
                log!("cannot connect to the app-server of Codex's account {account} {e}");
                me.retry_later(&account);
            }
        });
    }

    fn retry_later(self: &Arc<Self>, account: &str) {
        let mut inner = self.lock();
        let needed = inner
            .threads
            .values()
            .any(|t| t.account == account && t.needs_connection());
        let s = inner.server(account);
        if s.retry_timer.is_some() || !needed {
            return;
        }
        let ms = s.retry_ms;
        s.retry_ms = (ms * 2).min(RETRY_MAX);
        let me = self.clone();
        let a = account.to_string();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            me.lock().server(&a).retry_timer = None;
            me.connect_in_background(&a);
        });
        s.retry_timer = Some(timer.abort_handle());
    }

    fn on_closed(self: &Arc<Self>, rpc: &Arc<CodexRpc>) {
        let account = {
            let mut inner = self.lock();
            let Some((account, s)) = inner
                .servers
                .iter_mut()
                .find(|(_, s)| s.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc)))
            else {
                return;
            };
            s.rpc = None;
            let account = account.clone();
            for t in inner.threads.values_mut().filter(|t| t.account == account) {
                // Loaded again with the connection when an input waits for it.
                if t.hibernated.is_some() {
                    t.waking = false;
                    continue;
                }
                // Kept when the connection ends before the thread is loaded again.
                t.was_active |= t.active();
                t.info.status = SessionStatus::Unknown;
                t.pending.clear();
                t.turn_id = None;
                t.stop_resume_retry();
                // Probed again once it is loaded again: until that tells, nothing is known of its sandbox.
                t.forget_sandbox_check();
            }
            account
        };
        log!("the connection to the app-server of Codex's account {account} ended");
        self.changed();
        self.retry_later(&account);
    }

    /// Loads a thread into this connection, and catches up with what happened while it was away.
    fn resume(self: &Arc<Self>, rpc: Arc<CodexRpc>, id: String, serial: u64) -> BoxFuture<'static, ()> {
        let me = self.clone();
        Box::pin(async move {
            let permitting = me.permitting(&id);
            let _held = permitting.lock().await;
            if let Some(t) = me.lock().thread(&id, serial) {
                t.stop_resume_retry();
            }
            match me.try_resume(&rpc, &id, serial).await {
                Ok(()) => {}
                Err(e) if is_rpc_failure(&e, "no rollout found") => {
                    log!("Codex no longer has the thread {id}");
                    me.forget(&id, serial, "gone").await;
                }
                Err(e) => {
                    log!("could not load the thread {id} {e}", e = e.logged());
                    let asleep = me.lock().thread(&id, serial).is_some_and(|t| t.hibernated.is_some());
                    if asleep {
                        me.wake_failed(&id, serial, &e.to_string());
                    } else {
                        me.retry_resume(rpc, id, serial);
                    }
                }
            }
        })
    }

    /// resume's loading; its caller holds the thread's `permitting`.
    async fn try_resume(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        if let Some(t) = self.lock().thread(id, serial) {
            t.permitted = false;
        }
        // A chat goes on with its settings: thread/resume would give it the person's. Gasho's MCP server is given
        // again to a thread started with it.
        let mut params = json!({ "threadId": id, "excludeTurns": true });
        if self.is_chat(id) {
            crate::chat::codex_chat_params(&mut params);
        }
        self.keep_subtask(id, rpc, &mut params).await?;
        self.add_mcp(self.tools_again(id), Some(id), &mut params);
        let r = rpc.request("thread/resume", params).await?;
        let thread = r.get("thread").cloned().unwrap_or(Value::Null);
        let (active, stopped, named) = {
            let mut inner = self.lock();
            // What ran in the background is no longer known: the app-server may have started again without it.
            inner.agents.retain(|_, a| a.parent != id);
            inner.thread(id, serial).map_or((false, false, None), |t| {
                t.calls.clear();
                t.background.clear();
                t.apply_thread(&thread, &r);
                // Its first message went while gasho-daemon was away, or from another of Codex's clients.
                let named = str_at(&thread, "preview")
                    .filter(|p| !p.is_empty())
                    .and_then(|p| t.name_after(p));
                (t.active(), t.was_active && t.info.status == SessionStatus::Idle, named)
            })
        };
        if let Some(name) = named {
            self.tell_name(rpc, id, &name);
        }
        self.permit_again(rpc, id, serial).await?;
        // The turn it works in, or the one it was working in, with how that ended.
        let turn = if active || stopped {
            last_turn(rpc, id).await?
        } else {
            None
        };
        if active && let Some(t) = self.lock().thread(id, serial) {
            t.turn_id = turn.as_ref().and_then(going_on);
        }
        self.describe(id, serial).await;
        self.catch_up(rpc, id, serial, turn.as_ref()).await?;
        self.recheck_sent(rpc, id, serial).await?;
        let (said, woke) = {
            let mut inner = self.lock();
            // The file says that the turn was under way: the next gasho-daemon tells its end, which is told once.
            if inner.left {
                return Ok(());
            }
            inner.thread(id, serial).map_or((None, false), |t| {
                t.was_active = false;
                t.resume_retry_ms = RETRY_MIN;
                let woke = t.hibernated.take().is_some();
                if woke {
                    // Counted as launched now, as Claude Code's sessions are once woken: one woken without an input is
                    // not hibernated again at the next check, its last activity being long past.
                    t.launched_at = now_ms();
                }
                t.waking = false;
                t.resume_error = None;
                (event_summary(t.said.as_deref()), woke)
            })
        };
        if woke {
            log!("Codex's thread {id} is loaded again");
        }
        // The end of the turn is kept before it is told, so that it is told once.
        if woke || stopped {
            self.save().await;
        }
        let switched = self.lock().switched.remove(id);
        if stopped {
            let status = turn.as_ref().and_then(|t| str_at(t, "status"));
            let (event, summary) = match status {
                _ if switched => ("StopFailure", event_summary(Some(STOPPED_BY_SWITCH))),
                Some("interrupted") => ("StopFailure", event_summary(Some(TURN_CUT))),
                Some("failed") => ("StopFailure", event_summary(turn.as_ref().and_then(error_message))),
                _ => ("Stop", said),
            };
            self.event(id, serial, event, summary, None);
        }
        self.flush_in_background(id.into(), serial);
        self.schedule_sandbox_probe(rpc, id, serial);
        Ok(())
    }

    /// An input marked `recheck`: taken off the queue if a turn started with it once sending it began, so that it is not
    /// sent twice; sent as any other otherwise.
    async fn recheck_sent(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        let Some((q, at, once)) = self.lock().thread(id, serial).and_then(|t| {
            let q = t.queue.front().filter(|q| q.recheck)?;
            let once = !matches!(kind_of(&q.text, q.shell), InputKind::Message);
            Some((q.clone(), q.typing_at.map_or(0, |a| a.0), once))
        }) else {
            return Ok(());
        };
        // A command for the shell or a compaction leaves no message to look for, and may have run: not sent again.
        if once {
            let popped = self.lock().thread(id, serial).is_some_and(|t| {
                let recheck = t.queue.front().is_some_and(|q| q.recheck);
                if recheck {
                    t.queue.pop_front();
                }
                recheck
            });
            if popped {
                log!("the input to {id} may have run before gasho-daemon knew it; it is not sent again");
                self.event(id, serial, "StopFailure", event_summary(Some(MAY_HAVE_RUN)), None);
                self.save().await;
            }
            return Ok(());
        }
        let taken = match rpc
            .request(
                "thread/turns/list",
                json!({ "threadId": id, "limit": 5, "sortDirection": "desc", "itemsView": "summary" }),
            )
            .await
        {
            Ok(r) => sent_since(&r, &q, at),
            Err(e) if is_rpc_failure(&e, "not materialized") => false,
            Err(e) => return Err(e),
        };
        {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else {
                return Ok(());
            };
            if !t.queue.front().is_some_and(|q| q.recheck) {
                return Ok(());
            }
            if taken {
                t.queue.pop_front();
            } else if let Some(q) = t.queue.front_mut() {
                q.recheck = false;
                q.typing_at = None;
            }
        }
        if taken {
            log!("Codex took the input for {id} before gasho-daemon knew it; it is not sent again");
        }
        self.save().await;
        Ok(())
    }

    /// Tells Codex the name a thread took from its first message, so that its own lists show it too.
    fn tell_name(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, name: &str) {
        log!(
            "Codex's thread {id} is named \"{}\" after its first message",
            aside(name)
        );
        let (rpc, id, name) = (rpc.clone(), id.to_string(), name.to_string());
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = rpc
                .request("thread/name/set", json!({ "threadId": id, "name": name }))
                .await
            {
                log!("could not name the thread {id} {e}", e = e.logged());
            }
            me.save().await;
            me.changed();
        });
    }

    /// Loads a thread again after a while: the others on the connection work, so the connection stays.
    fn retry_resume(self: &Arc<Self>, rpc: Arc<CodexRpc>, id: String, serial: u64) {
        let ms = {
            let mut inner = self.lock();
            if !inner.rpc_is(&rpc) {
                return;
            }
            let Some(t) = inner.thread(&id, serial) else { return };
            t.info.status = SessionStatus::Unknown;
            t.turn_id = None;
            t.resume_retry_ms
        };
        self.changed();
        let me = self.clone();
        let (rid, rrpc) = (id.clone(), rpc.clone());
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let again = {
                let mut inner = me.lock();
                let same = inner.rpc_is(&rrpc);
                inner.thread(&rid, serial).map(|t| t.resume_timer = None).is_some() && same
            };
            if again {
                me.resume(rrpc, rid, serial).await;
            }
        });
        let mut inner = self.lock();
        match inner.thread(&id, serial) {
            Some(t) => {
                t.resume_timer = Some(timer.abort_handle());
                t.resume_retry_ms = (t.resume_retry_ms * 2).min(RETRY_MAX);
            }
            None => timer.abort(),
        }
    }

    // ---- what the app-server says ----

    fn on_notification(self: &Arc<Self>, rpc: &Arc<CodexRpc>, method: &str, params: &Map<String, Value>) {
        let Some(id) = params.get("threadId").and_then(Value::as_str) else {
            return;
        };
        if self.lock().agents.contains_key(id) {
            self.on_agent(id, method, params);
            return;
        }
        let mut said = Said::default();
        let (mut flush, mut save, mut probe, mut resume, mut days) = (false, false, false, None, None);
        let serial = {
            let mut inner = self.lock();
            let rpc = inner.rpc_is(rpc).then(|| rpc.clone());
            let Some(t) = inner.threads.get_mut(id) else { return };
            let mut agents = Vec::new();
            match method {
                "thread/status/changed" => {
                    let active = t.active();
                    t.info.status = session_status_of(params.get("status"));
                    flush = true;
                    save = t.active() != active;
                }
                "thread/name/updated" => {
                    let name = params.get("threadName").and_then(Value::as_str).map(String::from);
                    if name.as_deref().is_some_and(|n| !n.is_empty()) {
                        t.auto_name = false;
                    }
                    t.set_name(name);
                    save = true;
                }
                "thread/settings/updated" => {
                    let settings = params.get("threadSettings").unwrap_or(&Value::Null);
                    let before = (t.info.fast, t.info.plan, t.permission.clone());
                    if settings.get("sandboxPolicy").is_some() {
                        // While it is loaded again, it is probed once it has what the person chose (try_resume).
                        probe = t.take_sandbox_policy(settings) && t.permitted;
                        // Of one that is not loaded, what the person chose goes: it is given that as it is loaded again
                        // (permit_again).
                        if t.permitted {
                            t.access = Access::of_codex(settings);
                            t.permission.told_since(Settings::of(settings));
                        }
                    }
                    t.note_switches(settings);
                    save = (t.info.fast, t.info.plan, t.permission.clone()) != before;
                }
                "thread/tokenUsage/updated" => {
                    let usage = params.get("tokenUsage").unwrap_or(&Value::Null);
                    let now = now_ms();
                    if let Some(c) = context_of(t.info.context.as_ref(), usage, now) {
                        t.info.context = Some(c);
                    }
                    let seen = usage_of_breakdown(usage.get("total").unwrap_or(&Value::Null));
                    let counted = t.usage.get_or_insert_with(|| ThreadUsage::awaiting(IndexMap::new()));
                    if counted.report(seen, now) {
                        days = Some(counted.days().clone());
                        save = true;
                    }
                }
                // Unloaded because Gasho left it to hibernate it: an input loads it again. Or give_orchestration does.
                "thread/closed" if t.hibernated.is_some() || t.leaving => return,
                "thread/closed" => match rpc {
                    Some(rpc) => resume = Some(rpc),
                    None => return,
                },
                "turn/started" => {
                    t.told.clear();
                    t.turns_started += 1;
                    t.spent = false;
                    t.turn_id = params
                        .get("turn")
                        .and_then(|turn| turn.get("id"))
                        .and_then(Value::as_str)
                        .map(String::from);
                    t.said = None;
                    t.info.last_activity_at = Some(Int(now_ms()));
                    let summary = event_summary(t.sent_text.take().as_deref());
                    said.events.push(("UserPromptSubmit", summary, None));
                }
                "turn/completed" => said = on_turn_end(t, params.get("turn").unwrap_or(&Value::Null)),
                "item/started" => {
                    let item = params.get("item").cloned().unwrap_or(Value::Null);
                    if matches!(str_at(&item, "type"), Some("commandExecution" | "fileChange")) {
                        t.items.insert(text_of(item.get("id")), item.clone());
                    }
                    said.appended = t.add_entries(entries_of_item(&item, true));
                    said.events.extend(tool_started(&mut t.calls, &item));
                    said.commands.extend(command_of(&item));
                }
                "item/completed" => {
                    let item = params.get("item").cloned().unwrap_or(Value::Null);
                    let item_id = text_of(item.get("id"));
                    t.items.remove(&item_id);
                    t.background.shift_remove(&item_id);
                    agents = spawned(&item, id);
                    for (agent_id, a) in &agents {
                        t.background.insert(agent_id.clone(), a.task(agent_id));
                    }
                    if matches!(str_at(&item, "type"), Some("agentMessage" | "plan"))
                        && let Some(text) = str_at(&item, "text").filter(|t| !t.is_empty())
                    {
                        t.said = Some(text.into());
                    }
                    t.info.last_activity_at = Some(Int(now_ms()));
                    if let Some(source) = checked_card(&item) {
                        t.cards.add(source.into());
                    }
                    said.appended = t.add_entries(entries_of_item(&item, false));
                    said.events.extend(tool_ended(&mut t.calls, &item, t.turn_id.is_some()));
                }
                // Answered here, in a terminal, or by another client.
                "serverRequest/resolved" => {
                    let key = format!("codex-{}", text_of(params.get("requestId")));
                    if t.pending.shift_remove(&key).is_none() {
                        return;
                    }
                }
                _ => return,
            }
            let serial = t.serial;
            inner.agents.extend(agents);
            serial
        };
        if let Some(rpc) = resume {
            tokio::spawn(self.resume(rpc, id.into(), serial));
            return;
        }
        self.tell(id, serial, said);
        if let Some(days) = days {
            (self.o.tokens)(id.into(), days);
        }
        if flush {
            self.flush_in_background(id.into(), serial);
        }
        if save {
            let me = self.clone();
            tokio::spawn(async move { me.save().await });
        }
        if probe {
            self.schedule_sandbox_probe(rpc, id, serial);
        }
        self.changed();
    }

    /// Reads the plan's usage limits on the connection numbered `connection`. Codex may tell none (a login with an API
    /// key) or fail to read them: the sessions then go on without them.
    async fn read_limits(self: Arc<Self>, rpc: Arc<CodexRpc>, connection: u64) {
        let answer = rpc.request("account/rateLimits/read", Value::Null).await;
        if let Err(e) = &answer {
            log!("Codex did not tell the usage limits of its plan {e}", e = e.logged());
        }
        self.take_read_limits(connection, answer.ok());
    }

    /// account/rateLimits/read on the app-server of `account` the sessions are connected to (usage.get); None while
    /// there is no connection to it, which this does not open.
    pub async fn read_limits_now(&self, account: &str) -> Option<Result<Value, String>> {
        let rpc = self.lock().rpc_of(account).filter(|r| r.open())?;
        Some(
            rpc.request("account/rateLimits/read", Value::Null)
                .await
                .map_err(|e| e.to_string()),
        )
    }

    /// The answer to account/rateLimits/read on the connection numbered `connection` (None when it failed). It is
    /// left out when it comes from an older connection, and gives only the plan once account/rateLimits/updated told
    /// the limits after it was sent; otherwise the limits are what it tells, none when it tells none.
    fn take_read_limits(&self, connection: u64, answer: Option<Value>) {
        {
            let mut inner = self.lock();
            let Some(s) = inner.servers.values_mut().find(|s| s.connection == connection) else {
                return;
            };
            let read = answer.and_then(|r| limits_of(snapshot_of_read(&r), None, now_ms()));
            let limits = match s.limits.clone() {
                Some(mut updated) if s.limits_updated => {
                    updated.plan = updated.plan.or_else(|| read.and_then(|r| r.plan));
                    Some(updated)
                }
                _ => read,
            };
            if s.limits == limits {
                return;
            }
            s.limits = limits;
        }
        self.changed();
    }

    /// account/rateLimits/updated on the connection numbered `connection`: a snapshot of another limit, or one
    /// without windows, keeps the limits known before.
    fn take_updated_limits(&self, connection: u64, snapshot: Option<&Value>) {
        {
            let mut inner = self.lock();
            let Some(s) = inner.servers.values_mut().find(|s| s.connection == connection) else {
                return;
            };
            let Some(limits) = limits_of(snapshot, s.limits.as_ref(), now_ms()) else {
                return;
            };
            s.limits = Some(limits);
            s.limits_updated = true;
        }
        self.changed();
    }

    /// Sends what a thread said: its new entries, then its events.
    fn tell(&self, id: &str, serial: u64, said: Said) {
        self.appended(id, serial, said.appended);
        for (event, summary, tool) in said.events {
            self.event(id, serial, event, summary, tool);
        }
        for c in said.commands {
            (self.o.command)(id, &c);
        }
        if let Some(reply) = said.ended {
            (self.o.turn_ended)(id.into(), reply);
        }
    }

    /// Tells the browsers of the entries appended to a thread's conversation, and of the turns they began (after
    /// them). The turns are known only once the conversation has been read.
    fn appended(&self, id: &str, serial: u64, mut entries: Vec<TranscriptEntry>) {
        if entries.is_empty() {
            return;
        }
        // Checked without the lock (Cards::placed), and sent in the order they came here: what was said while the
        // connection was gone (catch_up) is read beside what comes on the new one.
        let (placed, in_order) = match self.lock().thread(id, serial) {
            Some(t) => (t.cards.placed(&entries), Some(t.order.place())),
            None => Default::default(),
        };
        placed.attach(&mut entries);
        if let Some(o) = &in_order {
            o.wait();
        }
        let began = if entries.iter().any(|e| e.role != TranscriptEntryRole::Assistant) {
            self.lock()
                .thread(id, serial)
                .and_then(|t| t.transcript.as_ref())
                .map(|k| begun_by(&turns_of(&k.entries), &entries))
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

    /// What a subagent says: its tools are told as those of the thread that started it, as Claude Code tells a
    /// subagent's; while it works, it is listed among that thread's work in the background.
    fn on_agent(&self, id: &str, method: &str, params: &Map<String, Value>) {
        let (parent, serial, events) = {
            let mut inner = self.lock();
            let Inner { agents, threads, .. } = &mut *inner;
            let Some(a) = agents.get_mut(id) else { return };
            let Some(t) = threads.get_mut(&a.parent) else { return };
            let mut events = Vec::new();
            let item = params.get("item").unwrap_or(&Value::Null);
            match method {
                "turn/started" => {
                    a.turn = params
                        .get("turn")
                        .and_then(|turn| turn.get("id"))
                        .and_then(Value::as_str)
                        .map(String::from);
                    t.background.entry(id.into()).or_insert_with(|| a.task(id));
                }
                "turn/completed" => {
                    a.turn = None;
                    // The thread that started it may still be working: its tools end with its turn, or they would
                    // show as under way until that thread's turn ends. An interrupted turn completes none of them.
                    let ended = match params.get("turn").and_then(|turn| str_at(turn, "status")) {
                        Some("completed") => "PostToolUse",
                        _ => "PostToolUseFailure",
                    };
                    events.extend(a.calls.drain(..).map(|(_, c)| (ended, Some(c.summary), Some(c.tool))));
                    t.background.shift_remove(id);
                }
                "item/started" => events.extend(tool_started(&mut a.calls, item)),
                "item/completed" => events.extend(tool_ended(&mut a.calls, item, a.turn.is_some())),
                _ => return,
            }
            (a.parent.clone(), t.serial, events)
        };
        for (event, summary, tool) in events {
            self.event(&parent, serial, event, summary, tool);
        }
        self.changed();
    }

    fn on_request(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &Value, method: &str, params: &Map<String, Value>) {
        let Some(thread_id) = params.get("threadId").and_then(Value::as_str) else {
            return;
        };
        let notify = {
            let mut inner = self.lock();
            // Another client's thread is that client's to answer.
            let Some(t) = inner.threads.get_mut(thread_id) else {
                return;
            };
            let item = params
                .get("itemId")
                .and_then(Value::as_str)
                .and_then(|i| t.items.get(i));
            match request_of(id, method, params, item, now_ms()) {
                Some(request) => {
                    let key = request.info.id.clone();
                    let notify = t
                        .notified
                        .insert(key.clone())
                        .then(|| (t.serial, request.info.tool_name.clone(), request.info.summary.clone()));
                    t.pending.insert(key, request);
                    Some(notify)
                }
                None => None,
            }
        };
        let Some(notify) = notify else {
            log!("Codex asked {method}, which Gasho cannot answer");
            rpc.respond_error(id, NOT_SUPPORTED, &format!("Gasho cannot answer {method}"));
            return;
        };
        if let Some((serial, tool, summary)) = notify {
            self.event(thread_id, serial, "Notification", summary, Some(tool));
        }
        self.changed();
    }

    // ---- the permissions (codex_permissions.rs) ----

    /// session.setPermissions: changes how far the thread goes without asking the person, from its next turn on, to
    /// one of SessionPermissions.options. Its conversation goes on. A hibernated thread is given it when it is loaded
    /// again: it is changed only once that is written to the file.
    pub async fn set_permissions(self: &Arc<Self>, session_id: &str, permission: &str) -> CommandResult {
        let (serial, account, asleep) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            if let Some(why) = t.unchangeable() {
                return error(why);
            }
            (t.serial, t.account.clone(), t.hibernated.is_some())
        };
        let Some(preset) = Preset::find(permission) else {
            return error(NOT_OFFERED);
        };
        // Before `permitting` is held: see there.
        if !asleep && let Err(e) = self.ensure(&account).await {
            return error(e);
        }
        let permitting = self.permitting(session_id);
        let _held = permitting.lock().await;
        let (rpc, asleep) = {
            let mut inner = self.lock();
            let rpc = inner.rpc_of(&account);
            let Some(t) = inner.thread(session_id, serial) else {
                return error(NO_SESSION);
            };
            let asleep = t.hibernated.is_some().then(|| {
                let mut permission = t.permission.clone();
                permission.chose(preset);
                permission
            });
            (rpc, asleep)
        };
        if let Some(permission) = asleep {
            if let Err(e) = self.save_with(Some((session_id, serial, permission))).await {
                log!("could not keep the permissions of Codex's thread {session_id} {e}");
                return error(format!("権限を保存できなかったため、変えていません：{e}"));
            }
            log!("Codex's thread {session_id} is {} once it is loaded again", preset.id());
            self.changed();
            return result(true);
        }
        let Some(rpc) = rpc else {
            return error("Codex との接続が切れています。つながってから、もう一度選んでください。");
        };
        let changed = self.permit(&rpc, session_id, serial, preset).await;
        if let Err(e) = &changed {
            log!(
                "could not make Codex's thread {session_id} {} {e}",
                preset.id(),
                e = e.logged()
            );
            if let Some(t) = self.lock().thread(session_id, serial) {
                t.permission.refused(preset);
            }
        } else {
            log!("Codex's thread {session_id} is {} from its next turn on", preset.id());
        }
        let kept = self.try_save().await;
        self.changed();
        match (changed, kept) {
            (Err(e), _) => error(format!(
                "Codex のセッションの権限を変えられませんでした：{}",
                e.logged()
            )),
            (Ok(()), Err(e)) => {
                log!("could not keep the permissions of Codex's thread {session_id} {e}");
                CommandResult {
                    warning: Some(format!("{NOT_KEPT}：{e}")),
                    ..result(true)
                }
            }
            (Ok(()), Ok(())) => result(true),
        }
    }

    /// The thread's own (Thread::permitting).
    fn permitting(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let inner = self.lock();
        inner.threads.get(id).map(|t| t.permitting.clone()).unwrap_or_default()
    }

    fn permission_of(&self, id: &str) -> Permission {
        let inner = self.lock();
        inner.threads.get(id).map(|t| t.permission.clone()).unwrap_or_default()
    }

    /// Has the thread run with `preset` from its next turn on, and its sandbox probed when that is another. The caller
    /// holds its `permitting`.
    async fn permit(
        self: &Arc<Self>,
        rpc: &Arc<CodexRpc>,
        id: &str,
        serial: u64,
        preset: Preset,
    ) -> Result<(), RpcError> {
        let Some(params) = self.lock().thread(id, serial).map(|t| t.permission.params(id, preset)) else {
            return Ok(());
        };
        // Codex answers "{}", and tells what the thread has (thread/settings/updated) only when that changed: it has
        // what it was given once it answers without an error.
        rpc.request(SETTINGS_UPDATE, params).await?;
        // One that is being loaded again is probed once it is (try_resume).
        let probe = self
            .lock()
            .thread(id, serial)
            .is_some_and(|t| t.permit(preset) && t.permitted);
        if probe {
            self.schedule_sandbox_probe(rpc, id, serial);
        }
        Ok(())
    }

    /// Gives the thread, about to be sent an input, what the person narrowed it to when Codex did not take that.
    async fn settle(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        let unsettled = self.lock().thread(id, serial).and_then(|t| t.permission.unsettled());
        match unsettled {
            Some(preset) => self.permit(rpc, id, serial, preset).await,
            None => Ok(()),
        }
    }

    /// Gives the thread, just loaded again, what the person chose for it, when Codex says it has anything else. When
    /// Codex does not take it, the thread is left again as a hibernated one, which says why (wake_failed): it does not
    /// go on with permissions that the person did not choose, whether wider or narrower.
    async fn permit_again(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        let due = self.lock().thread(id, serial).and_then(|t| t.permission.due_now());
        let Some(preset) = due else {
            if let Some(t) = self.lock().thread(id, serial) {
                t.permission.settled();
                t.permitted = true;
            }
            return Ok(());
        };
        let Err(e) = self.permit(rpc, id, serial, preset).await else {
            if let Some(t) = self.lock().thread(id, serial) {
                t.permitted = true;
            }
            return Ok(());
        };
        // Loaded again with the next connection, which gives it them: nothing is sent to it before.
        if matches!(e, RpcError::Closed(_)) {
            return Err(e);
        }
        if let Some(t) = self.lock().thread(id, serial) {
            t.was_active |= t.active();
            t.hibernated.get_or_insert_with(now_ms);
            t.turn_id = None;
            t.pending.clear();
            // What it is loaded with the next time.
            t.permit(preset);
            t.forget_sandbox_check();
        }
        if let Err(e) = rpc.request("thread/unsubscribe", json!({ "threadId": id })).await {
            log!("could not leave the thread {id} {e}", e = e.logged());
        }
        self.save().await;
        let why = |m: String| format!("選ばれている権限（{}）にできませんでした：{m}", preset.id());
        Err(match e {
            RpcError::Failed { message, code, data } => RpcError::Failed {
                message: why(message),
                code,
                data,
            },
            RpcError::Other(m) => RpcError::Other(why(m)),
            closed => closed,
        })
    }

    /// Gives the copy that `forked` (thread/fork's answer) has what the person chose for the thread copied
    /// (`permission`), when Codex says it has anything else. When Codex does not take it, the copy is left, and is no
    /// session of Gasho's.
    async fn permit_fork(&self, rpc: &CodexRpc, forked: &Value, permission: &Permission) -> Result<(), String> {
        let id = forked.get("thread").and_then(|t| str_at(t, "id"));
        // Without an id, `adopt` says what is wrong with the answer.
        let (Some(preset), Some(id)) = (permission.due(&Settings::of(forked)), id) else {
            return Ok(());
        };
        let Err(e) = rpc.request(SETTINGS_UPDATE, permission.params(id, preset)).await else {
            return Ok(());
        };
        if let Err(e) = rpc.request("thread/unsubscribe", json!({ "threadId": id })).await {
            log!("could not leave the thread {id} {e}", e = e.logged());
        }
        Err(format!(
            "フォーク先を、フォーク元で選ばれている権限（{}）にできなかったため、フォークしていません：{}",
            preset.id(),
            e.logged()
        ))
    }

    // ---- sending ----

    /// Starts a turn with the next input, if the thread can take it.
    fn flush(self: &Arc<Self>, id: String, serial: u64) -> BoxFuture<'static, Sent> {
        let me = self.clone();
        Box::pin(async move {
            let mut out = Sent::default();
            // What is being sent sends the next one itself.
            if me.lock().thread(&id, serial).is_none_or(|t| t.sending) {
                return out;
            }
            let permitting = me.permitting(&id);
            let held = permitting.lock().await;
            let (rpc, input, gives, cwd, started, simplify) = {
                let mut inner = me.lock();
                let rpc = inner.threads.get(&id).and_then(|t| inner.rpc_of(&t.account));
                let Some(t) = inner.thread(&id, serial) else {
                    return out;
                };
                let (Some(rpc), Some(input)) = (rpc, t.queue.front().cloned()) else {
                    return out;
                };
                if t.sending || t.info.status != SessionStatus::Idle || t.hibernated.is_some() {
                    return out;
                }
                // Not until it is known whether Codex took it already.
                if t.queue.front().is_some_and(|q| q.recheck) {
                    return out;
                }
                t.sending = true;
                t.sent_text = Some(input.text.clone());
                if let Some(q) = t.queue.front_mut() {
                    q.typing_at = Some(Int(now_ms()));
                }
                if let Some(on) = input.simplify {
                    t.info.simplify = on.then_some(true);
                }
                let simplify = t.info.simplify == Some(true);
                if let Some(on) = input.gassho_mode {
                    t.gassho_mode = on;
                }
                // Not again when an input before it, which waited too, was given them: it asks for nothing more then,
                // nor does it undo what the person switched since.
                let gives = input.orchestration == Some(true) && !t.tools.orchestration;
                (rpc, input, gives, t.info.cwd.clone(), t.turns_started, simplify)
            };
            me.save().await;
            if let Err(e) = me.settle(&rpc, &id, serial).await {
                log!(
                    "Codex's thread {id} is sent nothing with the permissions it has {e}",
                    e = e.logged()
                );
                let closed = matches!(e, RpcError::Closed(_));
                let again = {
                    let mut inner = me.lock();
                    let Some(t) = inner.thread(&id, serial) else {
                        return out;
                    };
                    t.sending = false;
                    t.sent_text = None;
                    if !closed {
                        t.queue.pop_front();
                    } else if let Some(q) = t.queue.front_mut() {
                        // Sent once connected again: the thread is given them as it is loaded (permit_again).
                        q.typing_at = None;
                    }
                    !closed && !t.queue.is_empty()
                };
                me.save().await;
                if again {
                    me.flush_in_background(id.clone(), serial);
                }
                out.refused = (!closed).then(|| format!("{NOT_NARROWED}：{e}"));
                return out;
            }
            if gives && let Err(why) = me.give_orchestration(&rpc, &id, serial).await {
                log!("could not give Codex's thread {id} the orchestration tools {why}");
                out.left.push((SwitchField::Orchestration, not_given(&shown(&why))));
                // Not even loaded again without them: the input waits until it is.
                let waits = me.lock().thread(&id, serial).is_some_and(|t| {
                    let waits = t.hibernated.is_some();
                    if waits {
                        t.sending = false;
                        t.sent_text = None;
                    }
                    if let Some(q) = t.queue.front_mut() {
                        q.orchestration = None;
                        q.typing_at = q.typing_at.filter(|_| !waits);
                    }
                    waits
                });
                if waits {
                    me.save().await;
                    return out;
                }
            }
            out.left.extend(me.switch(&rpc, &id, serial, &input).await);
            let kind = kind_of(&input.text, input.shell);
            let once = !matches!(kind, InputKind::Message);
            let r = match kind {
                InputKind::Shell(command) => rpc
                    .request("thread/shellCommand", json!({ "threadId": id, "command": command }))
                    .await
                    .map(|_| Started::Untold),
                InputKind::Compact => rpc
                    .request("thread/compact/start", json!({ "threadId": id }))
                    .await
                    .map(|_| Started::Untold),
                InputKind::Message => {
                    if simplify && !tell_simplify(&rpc, &id).await {
                        // Not shown as on when the agent is not told.
                        if let Some(t) = me.lock().thread(&id, serial) {
                            t.info.simplify = None;
                        }
                    }
                    me.tell_gassho_mode(&rpc, &id, serial).await;
                    me.tell_orchestration(&rpc, &id, serial).await;
                    let sent = message_input(&rpc, &cwd, &input).await;
                    let mut params = json!({ "threadId": id, "input": sent });
                    if let Some(m) = &input.model {
                        params["model"] = json!(m);
                    }
                    if let Some(e) = &input.effort {
                        params["effort"] = json!(e);
                    }
                    rpc.request("turn/start", params).await.map(|v| {
                        Started::Turn(
                            v.get("turn")
                                .and_then(|t| t.get("id"))
                                .and_then(Value::as_str)
                                .map(String::from),
                        )
                    })
                }
            };
            let mut refused = None;
            let mut untold = false;
            let mut named = None;
            let mut goal = false;
            let again = {
                let mut inner = me.lock();
                let same = inner.rpc_is(&rpc);
                let Some(t) = inner.thread(&id, serial) else {
                    return out;
                };
                match r {
                    Ok(Started::Turn(Some(turn))) => {
                        t.queue.pop_front();
                        goal = input.goal;
                        t.materialized = true;
                        named = t.name_after(&input.text);
                        // Codex keeps them for the next turns, and says nothing of them until the thread is loaded again.
                        if let Some(m) = input.model {
                            t.info.model = Some(m);
                        }
                        if let Some(e) = input.effort {
                            t.info.agent_effort = Some(e);
                        }
                        if t.last_turn_ended.as_deref() != Some(turn.as_str()) {
                            t.turn_id = Some(turn);
                            if t.info.status == SessionStatus::Idle {
                                t.info.status = SessionStatus::Busy;
                            }
                        }
                    }
                    Ok(Started::Untold) => {
                        t.queue.pop_front();
                        // Its turn may have started, and even ended, before the answer came.
                        if t.turns_started == started && t.info.status == SessionStatus::Idle {
                            t.info.status = SessionStatus::Busy;
                            untold = true;
                        }
                    }
                    // A command for the shell or a compaction may have run: it is not run a second time. Its turn has
                    // no message of the input to look for (recheck_sent).
                    Err(RpcError::Closed(_)) if once => {
                        t.sent_text = None;
                        t.queue.pop_front();
                        refused = Some(MAY_HAVE_RUN.to_string());
                    }
                    // Looked for in the thread's turns once connected: sent again if the thread did not take it.
                    Err(RpcError::Closed(_)) => {
                        t.sent_text = None;
                        if let Some(q) = t.queue.front_mut() {
                            q.recheck = true;
                        }
                    }
                    Ok(Started::Turn(None)) => {
                        t.sent_text = None;
                        t.queue.pop_front();
                        refused = Some("Codex が turn/start に正しく答えませんでした。".to_string());
                    }
                    Err(e) => {
                        t.sent_text = None;
                        t.queue.pop_front();
                        refused = Some(e.logged());
                    }
                }
                t.sending = false;
                // Nothing else would send the next one: the thread stayed idle (the input failed), or became idle
                // meanwhile.
                !t.queue.is_empty() && t.info.status == SessionStatus::Idle && same
            };
            drop(held);
            me.save().await;
            // After its turn has started, which Codex goes on from until the goal is reached; also when that has ended.
            if goal {
                let params = json!({ "threadId": id, "objective": input.text, "status": "active" });
                if let Err(e) = rpc.request("thread/goal/set", params).await {
                    log!("could not set the goal of Codex's thread {id} {e}", e = e.logged());
                    out.left.push((
                        SwitchField::Goal,
                        format!("発言は送りましたが、ゴールにできませんでした：{e}"),
                    ));
                }
            }
            if let Some(name) = named {
                me.tell_name(&rpc, &id, &name);
            }
            if again {
                me.flush_in_background(id.clone(), serial);
            }
            if untold {
                me.check_untold(rpc, id.clone(), serial, started);
            }
            out.refused = refused.map(|e| {
                log!("Codex did not take the input for {id} {e}");
                format!("Codex が発言を受け付けませんでした：{}", shown(&e))
            });
            out
        })
    }

    /// Switches the thread to the Fast and Plan of `input`, about to be sent; those Codex refused, with why. They are
    /// set for the thread apart from turn/start, which would refuse the message with them.
    async fn switch(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64, input: &CodexInput) -> Left {
        let mut left = Left::new();
        let Some(now) = self.lock().thread(id, serial).map(|t| t.info.clone()) else {
            return left;
        };
        if let Some(on) = input.fast.filter(|on| *on != (now.fast == Some(true))) {
            let params = json!({ "threadId": id, "serviceTier": on.then_some(FAST_TIER) });
            match rpc.request(SETTINGS_UPDATE, params).await {
                Ok(_) => {
                    if let Some(t) = self.lock().thread(id, serial) {
                        t.info.fast = on.then_some(true);
                    }
                }
                Err(e) => left.push((SwitchField::Fast, format!("Fast を切り替えられませんでした：{e}"))),
            }
        }
        if let Some(on) = input.plan.filter(|on| *on != (now.plan == Some(true))) {
            // Codex sets the mode only together with the model and the effort level it runs with.
            let settings = json!({
                "model": input.model.as_ref().or(now.model.as_ref()),
                "reasoning_effort": input.effort.as_ref().or(now.agent_effort.as_ref()),
                "developer_instructions": null,
            });
            let mode = json!({ "mode": if on { "plan" } else { "default" }, "settings": settings });
            match rpc
                .request(SETTINGS_UPDATE, json!({ "threadId": id, "collaborationMode": mode }))
                .await
            {
                Ok(_) => {
                    if let Some(t) = self.lock().thread(id, serial) {
                        t.info.plan = on.then_some(true);
                    }
                }
                Err(e) => left.push((SwitchField::Plan, format!("Plan を切り替えられませんでした：{e}"))),
            }
        }
        for (field, why) in &left {
            log!("Codex's thread {id} {}{}", aside(why), filed(format!(" ({field:?})")));
        }
        left
    }

    /// Gives the thread, started without them, the orchestration tools: Codex takes a thread's MCP servers only as it
    /// loads the thread, so it is left and loaded again. Why not, with the thread as it was; it is left hibernated when
    /// it is not loaded again even so.
    async fn give_orchestration(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), String> {
        let Some((works, said)) = self
            .lock()
            .thread(id, serial)
            .map(|t| (!t.background.is_empty(), t.materialized))
        else {
            return Err(NO_SESSION.into());
        };
        if works {
            return Err("バックグラウンドの作業が動いています。切り替えると止まるので、終わってからもう一度オンにしてください。".into());
        }
        // Of a thread nothing was said in, Codex has nothing to load again until it is told something.
        if !said {
            tell(rpc, id, &Tell::Rule.text()).await.map_err(|e| e.logged())?;
        }
        if let Some(t) = self.lock().thread(id, serial) {
            t.leaving = true;
            t.tools.orchestration = true;
            t.orchestration = if said { Switched::GIVEN } else { Switched::default() };
        }
        let loaded = async {
            rpc.request("thread/unsubscribe", json!({ "threadId": id })).await?;
            self.try_resume(rpc, id, serial).await
        };
        let r = loaded.await;
        if r.is_err() {
            if let Some(t) = self.lock().thread(id, serial) {
                t.tools.orchestration = false;
                t.orchestration = Switched::default();
            }
            if let Err(e) = self.try_resume(rpc, id, serial).await {
                log!("could not load the thread {id} {e}", e = e.logged());
                if let Some(t) = self.lock().thread(id, serial) {
                    t.hibernated = Some(now_ms());
                    t.forget_sandbox_check();
                }
                self.wake_failed(id, serial, &e.to_string());
            }
        }
        if let Some(t) = self.lock().thread(id, serial) {
            t.leaving = false;
        }
        r.map_err(|e| e.logged())
    }

    /// Tells the thread, before a message, what is due of its orchestration tools (Switched::due). With the next one
    /// when Codex did not take it.
    async fn tell_orchestration(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64) {
        let Some(due) = self.lock().thread(id, serial).and_then(|t| t.orchestration.due()) else {
            return;
        };
        match tell(rpc, id, &due.text()).await {
            Ok(()) => {
                if let Some(t) = self.lock().thread(id, serial) {
                    t.orchestration.tell = None;
                }
            }
            Err(e) => log!(
                "could not tell Codex's thread {id} of its orchestration tools {e}",
                e = e.logged()
            ),
        }
    }

    /// The thread's own (Thread::gassho_telling).
    fn gassho_telling(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let inner = self.lock();
        inner
            .threads
            .get(id)
            .map(|t| t.gassho_telling.clone())
            .unwrap_or_default()
    }

    /// Tells the thread, before a message, of the Gassho mode when it was switched since Codex was last told: what is
    /// told stays in the conversation. With the next one when Codex did not take it.
    async fn tell_gassho_mode(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64) {
        let telling = self.gassho_telling(id);
        let held = telling.lock().await;
        let on = match self.lock().thread(id, serial) {
            Some(t) if t.gassho_mode != t.gassho_told => t.gassho_mode,
            _ => return,
        };
        let rule = if on {
            crate::gassho_mode::ON_RULE_KEPT
        } else {
            crate::gassho_mode::OFF_RULE
        };
        match tell(rpc, id, rule).await {
            Ok(()) => {
                if let Some(t) = self.lock().thread(id, serial) {
                    t.gassho_told = on;
                }
                drop(held);
                // Before the message is sent: a gasho-daemon that starts again meanwhile does not tell it twice.
                self.save().await;
            }
            Err(e) => log!(
                "could not tell Codex's thread {id} of the Gassho mode {e}",
                e = e.logged()
            ),
        }
    }

    /// Reads the thread's status again when the turn of a command for the shell or a compaction has not started a while
    /// after Codex took it: the thread is not left busy, and its inputs waiting, for a turn that never comes.
    fn check_untold(self: &Arc<Self>, rpc: Arc<CodexRpc>, id: String, serial: u64, started: u64) {
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(UNTOLD_CHECK_MS)).await;
            let stuck = me.lock().thread(&id, serial).is_some_and(|t| {
                t.turns_started == started && t.turn_id.is_none() && t.info.status == SessionStatus::Busy
            });
            if stuck && me.lock().rpc_is(&rpc) {
                log!("no turn started for the input to {id}: reading its status again");
                me.read_status(&rpc, &id, serial).await;
            }
        });
    }

    /// Takes the status Codex gives the thread now in place of a busy one with no turn going on, and sends what waits
    /// if it is idle.
    async fn read_status(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) {
        let read = match rpc.request("thread/read", json!({ "threadId": id })).await {
            Ok(r) => r,
            Err(e) => {
                log!("could not read the status of {id} {e}", e = e.logged());
                return;
            }
        };
        let status = session_status_of(read.get("thread").and_then(|t| t.get("status")));
        if status == SessionStatus::Unknown {
            return;
        }
        let flush = {
            let mut inner = self.lock();
            let same = inner.rpc_is(rpc);
            let Some(t) = inner.thread(id, serial) else { return };
            if !same || t.turn_id.is_some() || t.info.status != SessionStatus::Busy || status == t.info.status {
                return;
            }
            t.info.status = status;
            status == SessionStatus::Idle
        };
        if flush {
            self.flush_in_background(id.into(), serial);
        }
        self.changed();
    }

    fn flush_in_background(self: &Arc<Self>, id: String, serial: u64) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Some(e) = me.flush(id.clone(), serial).await.refused {
                me.event(&id, serial, "StopFailure", event_summary(Some(&e)), None);
            }
            me.changed();
        });
    }

    // ---- the conversation ----

    async fn read_once(self: &Arc<Self>, id: &str, serial: u64) -> Result<(), String> {
        let loading = {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else {
                return Ok(());
            };
            if t.transcript.is_some() {
                return Ok(());
            }
            match &t.loading {
                Some(l) => l.clone(),
                None => {
                    let me = self.clone();
                    let id = id.to_string();
                    let account = t.account.clone();
                    let l: Loading = async move {
                        let read = async {
                            let rpc = me.ensure(&account).await?;
                            me.read(&rpc, &id).await.map_err(|e| e.to_string())
                        }
                        .await;
                        let mut inner = me.lock();
                        if let Some(t) = inner.thread(&id, serial) {
                            if let Ok((entries, cards)) = &read {
                                t.cards.add_older(cards.clone());
                                let mut known = Known::new(entries.clone());
                                for e in std::mem::take(&mut t.buffered) {
                                    if known.ids.insert(e.uuid.clone()) {
                                        known.entries.push(e);
                                    }
                                }
                                t.transcript = Some(known);
                            }
                            t.buffered.clear();
                            t.loading = None;
                        }
                        read.map(|_| ())
                    }
                    .boxed()
                    .shared();
                    t.loading = Some(l.clone());
                    l
                }
            }
        };
        loading.await
    }

    /// The whole conversation of a thread, page by page, and the G2RUSL texts it passed through g2_check.
    async fn read(&self, rpc: &Arc<CodexRpc>, id: &str) -> Result<(Vec<TranscriptEntry>, Cards), RpcError> {
        let mut turns: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({
                "threadId": id, "sortDirection": "asc", "limit": TURNS_PAGE, "itemsView": "notLoaded",
            });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let r = match rpc.request("thread/turns/list", params).await {
                Ok(r) => r,
                // A thread has no conversation to list until its first message.
                Err(e) if is_rpc_failure(&e, "not materialized") => return Ok(Default::default()),
                Err(e) => return Err(e),
            };
            turns.extend(r.get("data").and_then(Value::as_array).cloned().unwrap_or_default());
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        if turns.is_empty() {
            return Ok(Default::default());
        }
        let items = self.items(rpc, id).await?;
        Ok((transcript_of(&turns, &items), cards_in(&items)))
    }

    /// The items of a thread, each with its turn, page by page.
    async fn items(&self, rpc: &Arc<CodexRpc>, id: &str) -> Result<Vec<(String, Value)>, RpcError> {
        let mut items: Vec<(String, Value)> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({ "threadId": id, "limit": ITEMS_PAGE });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let r = rpc.request("thread/items/list", params).await?;
            for d in r.get("data").and_then(Value::as_array).into_iter().flatten() {
                items.push((text_of(d.get("turnId")), d.get("item").cloned().unwrap_or(Value::Null)));
            }
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// The whole texts of the messages `ids` (their entries' uuids) of a thread, read again: its conversation has those
    /// longer than a screen shows cut (codex_map::was_cut).
    pub async fn whole_texts(
        self: &Arc<Self>,
        session_id: &str,
        ids: &[String],
    ) -> Result<HashMap<String, String>, String> {
        let account = self.lock().threads.get(session_id).map(|t| t.account.clone());
        let connected = self.ensure(&account.ok_or("session not found")?).await;
        let rpc = connected.map_err(|e| shown(&e))?;
        let items = self.items(&rpc, session_id).await.map_err(|e| e.to_string())?;
        Ok(items
            .iter()
            .filter_map(|(_, item)| {
                let id = item.get("id")?.as_str().filter(|id| ids.iter().any(|i| i == id))?;
                Some((id.to_string(), whole_text(item)?))
            })
            .collect())
    }

    /// After a reconnection: what the conversation gained while the connection was gone reaches the browsers. One that
    /// this gasho-daemon has not read may be open in a browser since before it started: it is looked for in `turn`, the
    /// one the thread works in or was working in.
    async fn catch_up(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64, turn: Option<&Value>) -> Result<(), RpcError> {
        let read = self.lock().thread(id, serial).is_some_and(|t| t.transcript.is_some());
        // On the connection being opened: asking for a connection here would wait for the opening, which waits for
        // this.
        let (entries, cards) = match turn {
            _ if read => self.read(rpc, id).await?,
            Some(turn) => {
                let items = self.items(rpc, id).await?;
                (transcript_of(std::slice::from_ref(turn), &items), cards_in(&items))
            }
            None => return Ok(()),
        };
        let added = {
            let mut inner = self.lock();
            if !inner.rpc_is(rpc) {
                return Ok(());
            }
            let Some(t) = inner.thread(id, serial) else {
                return Ok(());
            };
            let added = t.add_entries(entries.clone());
            let said = entries.iter().rev().find(|e| {
                e.role == TranscriptEntryRole::Assistant
                    && matches!(e.blocks.first(), Some(TranscriptBlock::Text { .. }))
            });
            if let Some(TranscriptBlock::Text { text, .. }) = said.and_then(|e| e.blocks.first()) {
                t.said = Some(text.clone());
            }
            if read {
                t.transcript = Some(Known::new(entries));
            }
            t.cards.add_older(cards);
            added
        };
        self.appended(id, serial, added);
        Ok(())
    }

    // ---- the sessions ----

    /// Returns whether what is known of the folder changed.
    async fn describe(&self, id: &str, serial: u64) -> bool {
        let Some(cwd) = self.lock().thread(id, serial).map(|t| t.info.cwd.clone()) else {
            return false;
        };
        let Some(folder) = (self.o.describe)(cwd).await else {
            return false;
        };
        let mut inner = self.lock();
        let Some(t) = inner.thread(id, serial) else {
            return false;
        };
        let before = serde_json::to_string(&t.info).ok();
        t.info.github = folder.github;
        t.info.repos = folder.repos;
        t.info.worktree = folder.worktree;
        t.info.git_branch = folder.git_branch;
        serde_json::to_string(&t.info).ok() != before
    }

    async fn forget(&self, id: &str, serial: u64, reason: &str) {
        let cwd = {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else { return };
            t.stop_resume_retry();
            let cwd = t.info.cwd.clone();
            inner.threads.shift_remove(id);
            inner.agents.retain(|_, a| a.parent != id);
            cwd
        };
        self.save().await;
        (self.o.event)(hook_event(id, &cwd, "SessionEnd", Some(reason.into()), None));
        self.changed();
    }

    fn event(&self, id: &str, serial: u64, event: &str, summary: Option<String>, tool: Option<String>) {
        let Some(cwd) = self.lock().thread(id, serial).map(|t| t.info.cwd.clone()) else {
            return;
        };
        (self.o.event)(hook_event(id, &cwd, event, summary, tool));
    }

    async fn save(&self) {
        if let Err(e) = self.try_save().await
            && e != LEFT
        {
            log!("could not save {} {e}", self.o.file.display());
        }
    }

    /// save; why it could not be written.
    async fn try_save(&self) -> Result<(), String> {
        self.save_with(None).await
    }

    /// With `given`, the thread of that id (and serial) has those permissions in the file, and then here: until they are
    /// written nothing sees them, and when they cannot be, the thread has what it had.
    async fn save_with(&self, given: Option<(&str, u64, Permission)>) -> Result<(), String> {
        self.write(given, false).await
    }

    /// One write at a time, renamed over the file, so that an exit while writing leaves the last one. None comes after
    /// the `last`.
    async fn write(&self, given: Option<(&str, u64, Permission)>, last: bool) -> Result<(), String> {
        let _one = self.saving.lock().await;
        let list: Vec<Value> = {
            let mut inner = self.lock();
            if inner.left {
                return Err(LEFT.into());
            }
            inner.left = last;
            inner
                .threads
                .values()
                .map(|t| {
                    let mut o = Map::new();
                    o.insert("threadId".into(), json!(t.info.session_id));
                    o.insert("cwd".into(), json!(t.info.cwd));
                    if let Some(name) = t.info.name.as_ref().filter(|n| !n.is_empty()) {
                        o.insert("name".into(), json!(name));
                    }
                    o.insert("launchedAt".into(), json!(t.launched_at));
                    o.insert("account".into(), json!(t.account));
                    if let Some(p) = &t.info.launched_by {
                        o.insert("launchedBy".into(), json!(p));
                    }
                    if t.auto_name {
                        o.insert("autoName".into(), json!(true));
                    }
                    if t.tools.visuals {
                        o.insert("visuals".into(), json!(true));
                    }
                    if t.tools.steps {
                        o.insert("steps".into(), json!(true));
                    }
                    if t.tools.no_screen {
                        o.insert("noScreen".into(), json!(true));
                    }
                    if t.tools.table {
                        o.insert("tables".into(), json!(true));
                    }
                    if t.tools.browser {
                        o.insert("browser".into(), json!(true));
                    }
                    if t.tools.g2rusl {
                        o.insert("g2rusl".into(), json!(true));
                    }
                    if t.info.simplify == Some(true) {
                        o.insert("simplify".into(), json!(true));
                    }
                    if t.info.fast == Some(true) {
                        o.insert("fast".into(), json!(true));
                    }
                    if t.info.plan == Some(true) {
                        o.insert("plan".into(), json!(true));
                    }
                    if t.tools.orchestration {
                        o.insert("orchestration".into(), json!(true));
                    }
                    if !t.orchestration.is_default() {
                        o.insert("switched".into(), json!(t.orchestration));
                    }
                    if t.gassho_mode {
                        o.insert("gasshoMode".into(), json!(true));
                    }
                    if t.gassho_told {
                        o.insert("gasshoTold".into(), json!(true));
                    }
                    if let Some(s) = &t.subtask {
                        o.insert("subtask".into(), json!(s));
                    }
                    let permission = match &given {
                        Some((id, serial, p)) if *id == t.info.session_id && *serial == t.serial => p,
                        _ => &t.permission,
                    };
                    if !permission.is_unknown() {
                        o.insert("permission".into(), json!(permission));
                    }
                    if let Some(p) = &t.info.profile {
                        o.insert("profile".into(), json!(crate::chat::word_of(p)));
                    }
                    if let Some(at) = t.hibernated {
                        o.insert("hibernated".into(), json!({ "at": at }));
                    }
                    if t.active() || t.was_active {
                        o.insert("turn".into(), json!(true));
                        if !t.told.is_empty() {
                            o.insert("told".into(), json!(t.told));
                        }
                    }
                    if !t.queue.is_empty() {
                        o.insert("inputs".into(), json!(t.queue));
                    }
                    if let Some(u) = &t.usage {
                        o.insert("usage".into(), u.to_json());
                    }
                    Value::Object(o)
                })
                .collect()
        };
        let file = &self.o.file;
        let tmp = PathBuf::from(format!("{}.tmp", file.display()));
        let text = format!("{}\n", stringify_pretty(&Value::Array(list)));
        let written = async {
            use gasho_os::fs::OpenPrivate;
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .private()
                .open(&tmp)
                .await?;
            f.write_all(text.as_bytes()).await?;
            f.flush().await?;
            drop(f);
            tokio::fs::rename(&tmp, file).await
        };
        written.await.map_err(|e| e.to_string())?;
        // Before the next write, which has what the thread has here.
        if let Some((id, serial, permission)) = given
            && let Some(t) = self.lock().thread(id, serial)
        {
            t.access = permission.access();
            t.permission = permission;
        }
        Ok(())
    }
}

/// What the app-server answered to an input: turn/start, with the turn it started (if it said one), or a command for
/// the shell or a compaction, whose turn only turn/started tells.
enum Started {
    Turn(Option<String>),
    Untold,
}

/// What became of the next input to a thread: why Codex did not take it, and what it asked to switch that was not.
#[derive(Default)]
struct Sent {
    refused: Option<String>,
    left: Left,
}

/// Sets what a thread runs with from its next turn on, without starting one.
const SETTINGS_UPDATE: &str = "thread/settings/update";

/// Tells the thread `text` as the developer's, which the conversation does not list.
async fn tell(rpc: &Arc<CodexRpc>, id: &str, text: &str) -> Result<(), RpcError> {
    let told = json!({
        "type": "message", "role": "developer",
        "content": [{ "type": "input_text", "text": text }],
    });
    rpc.request("thread/inject_items", json!({ "threadId": id, "items": [told] }))
        .await?;
    Ok(())
}

/// Tells the thread of 「回答を簡略化」 before a message (g2/simplify.rs). Whether Codex took it.
async fn tell_simplify(rpc: &Arc<CodexRpc>, id: &str) -> bool {
    match tell(rpc, id, crate::g2::simplify::TOLD).await {
        Ok(()) => true,
        Err(e) => {
            log!(
                "could not tell Codex's thread {id} to simplify its replies {e}",
                e = e.logged()
            );
            false
        }
    }
}

/// What turn/start takes for a message: with the skill it names after "/", when Codex has one by that name for the
/// folder. Without one, the text goes as it is (as Claude Code's own commands that "/" does not list go).
async fn message_input(rpc: &CodexRpc, cwd: &str, input: &CodexInput) -> Value {
    if let Some(name) = slash_name(&input.text) {
        match rpc.request("skills/list", json!({ "cwds": [cwd] })).await {
            Ok(listed) => {
                if let Some(path) = skill_path(&listed, name) {
                    return skill_input(&input.text, &input.images, name, path);
                }
            }
            Err(e) => log!("could not list Codex's skills for {cwd} {e}", e = e.logged()),
        }
    }
    user_input(&input.text, &input.images)
}

/// The turn going on in a thread, if one is.
async fn active_turn(rpc: &CodexRpc, id: &str) -> Result<Option<String>, RpcError> {
    Ok(last_turn(rpc, id).await?.as_ref().and_then(going_on))
}

/// The id of a turn that has not ended.
fn going_on(turn: &Value) -> Option<String> {
    str_at(turn, "id")
        .filter(|_| str_at(turn, "status") == Some("inProgress"))
        .map(String::from)
}

/// The thread's last turn, without its items.
async fn last_turn(rpc: &CodexRpc, id: &str) -> Result<Option<Value>, RpcError> {
    let params = json!({ "threadId": id, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" });
    match rpc.request("thread/turns/list", params).await {
        Ok(r) => Ok(r.get("data").and_then(Value::as_array).and_then(|d| d.first()).cloned()),
        // A thread has no turns to list until its first message: a command for the shell may have run in it.
        Err(e) if is_rpc_failure(&e, "not materialized") => Ok(None),
        Err(e) => Err(e),
    }
}

/// Why an input cannot switch the thread to `model` and `effort`. Codex takes any, and fails the turn on a model it
/// does not have, or an effort level its model does not.
fn switch_problem(
    models: Option<&[AgentModel]>,
    t: &Thread,
    model: Option<&str>,
    effort: Option<&str>,
) -> Option<&'static str> {
    if model.is_none() && effort.is_none() {
        return None;
    }
    let Some(models) = models else {
        return Some("Codex のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。");
    };
    let find = |id: &str| models.iter().find(|m| m.id == id);
    if model.is_some_and(|m| find(m).is_none()) {
        return Some("このモデルは、この working server の Codex にありません。");
    }
    let effort = effort?;
    let takes = model_of_turn(t, model)
        .and_then(find)
        .is_some_and(|m| m.efforts.iter().any(|e| e == effort));
    (!takes).then_some("この Effort は、このモデルでは選べません。")
}

/// The model of the turn of an input that asks for `model`: that one, the last one an input waiting asks for, or the
/// thread's.
fn model_of_turn<'a>(t: &'a Thread, model: Option<&'a str>) -> Option<&'a str> {
    model
        .or_else(|| t.queue.iter().rev().find_map(|q| q.model.as_deref()))
        .or(t.info.model.as_deref())
}

/// Why the turn of an input that asks for `model` cannot run with Fast: Codex takes the switch and passes over it.
fn without_fast(models: Option<&[AgentModel]>, t: &Thread, model: Option<&str>) -> Option<String> {
    let on = model_of_turn(t, model);
    let known = models.unwrap_or_default().iter().find(|m| Some(m.id.as_str()) == on);
    if known.is_some_and(|m| m.fast == Some(true)) {
        return None;
    }
    let name = known.map(|m| m.name.as_str()).or(on).unwrap_or("このモデル");
    Some(format!("{name} では Fast を使えないので、切り替えていません。"))
}

/// The person's config of Codex for a thread in `cwd` (config/read). What a thread is started with that depends on it
/// is all taken from one reading.
async fn read_config(rpc: &CodexRpc, cwd: &str) -> Result<Value, RpcError> {
    rpc.request("config/read", json!({ "cwd": cwd })).await
}

/// Gives the params of thread/start, thread/resume or thread/fork what `sub` is kept to in `cwd`; `config`: the answer to
/// config/read.
async fn keep_to(sub: &Subtask, cwd: &str, config: &Value, params: &mut Value) {
    let repo = if sub.needs_repo() {
        repo_trusted_for(Path::new(cwd)).await
    } else {
        None
    };
    sub.codex_params(cwd, repo.as_deref(), config, params);
}

/// The folder whose trust Codex (0.180.0, git-utils/src/trust.rs) goes by in `cwd` when nothing is said of `cwd` itself:
/// the one that holds the git folder of its repository, and has it as its own `.git`. None where Codex finds none, so
/// for a submodule, a bare repository and their worktrees, whatever is said of the folder they are checked out in; and
/// where git does not tell.
async fn repo_trusted_for(cwd: &Path) -> Option<String> {
    let out = crate::git::git(cwd, &["rev-parse", "--absolute-git-dir", "--git-common-dir"])
        .await
        .ok()?;
    let (own, common) = out.trim_end().split_once('\n')?;
    let own = gasho_os::fs::real_path_async(own).await.ok()?;
    let common = gasho_os::fs::real_path_async(cwd.join(common)).await.ok()?;
    let main = common.parent()?;
    let dot_git = main.join(".git");
    let its_own = match tokio::fs::read_to_string(&dot_git).await {
        // A file that names the git folder: Codex follows it from a worktree only.
        Ok(_) if own == common => return None,
        Ok(names) => main.join(names.strip_prefix("gitdir:")?.trim()),
        Err(_) => dot_git,
    };
    (gasho_os::fs::real_path_async(its_own).await.ok()? == common).then(|| main.to_string_lossy().into_owned())
}

/// The models Codex offers (model/list, as its own picker lists them: see models_of), up to MODEL_PAGES pages.
pub(crate) async fn list_models(rpc: &CodexRpc) -> Result<Vec<CodexModel>, RpcError> {
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MODEL_PAGES {
        let r = rpc.request("model/list", json!({ "cursor": cursor })).await?;
        models.extend(models_of(&r));
        cursor = next_cursor(&r);
        if cursor.is_none() {
            break;
        }
    }
    Ok(models)
}

/// The model a thread of `model` (None: Codex's default) runs on, for people, and the effort levels it offers, given the
/// `models` Codex offers. For a model they do not have, any level one of them offers will do.
fn efforts_on<'a>(models: &'a [CodexModel], model: Option<&'a str>) -> (&'a str, Vec<String>) {
    let chosen = models.iter().find(|m| match model {
        Some(id) => m.id == id,
        None => m.is_default,
    });
    let offered = match chosen {
        Some(m) => m.efforts.clone(),
        None => models.iter().flat_map(|m| &m.efforts).fold(Vec::new(), |mut all, e| {
            if !all.contains(e) {
                all.push(e.clone());
            }
            all
        }),
    };
    let shown = model
        .or_else(|| chosen.map(|m| m.id.as_str()))
        .unwrap_or("既定のモデル");
    (shown, offered)
}

/// Why a session of `agent` (its name) cannot start on `model`, given the ids of the models the agent `offered`. As a line
/// of the log has it (`util::aside`): the files have the model asked for, and not what the agent said it offers.
pub(crate) fn model_problem<'a>(agent: &str, model: &str, offered: impl Iterator<Item = &'a str>) -> Option<String> {
    let offered: Vec<&str> = offered.collect();
    if offered.contains(&model) {
        return None;
    }
    Some(if offered.is_empty() {
        format!("{agent} がモデルの一覧を返さなかったので、モデル「{model}」があるか分かりません。")
    } else {
        format!(
            "モデル「{model}」は、この working server の {agent} にありません。あるのは {} です。",
            aside(offered.join("・"))
        )
    })
}

/// Why a thread of `model` (None: that of the person's config, `configured`, else Codex's default) cannot start at
/// `effort`, given the `models` Codex offers. As a line of the log has it, as model_problem: a model that was not asked for
/// is one that Codex named.
fn effort_problem(
    models: &[CodexModel],
    model: Option<&str>,
    configured: Option<&str>,
    effort: &str,
) -> Option<String> {
    let (on, offered) = efforts_on(models, model.or(configured));
    if offered.iter().any(|o| o == effort) {
        return None;
    }
    Some(if offered.is_empty() {
        format!("Codex がモデルの一覧を返さなかったので、Effort「{effort}」を使えるか分かりません。")
    } else {
        let on = if model.is_some() { on.to_string() } else { aside(on) };
        format!(
            "Codex（{on}）は Effort「{effort}」を受け付けません。受け付けるのは {} です。",
            aside(offered.join("・"))
        )
    })
}

/// The `model` and `effort` of agent.defaults that Codex offers a thread in a folder whose config names `configured`,
/// and why the others are left out. With no models listed nothing can be told, and they go as they are.
fn usable<'a>(
    models: &[CodexModel],
    configured: Option<&str>,
    model: Option<&'a str>,
    effort: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>, Option<String>) {
    if models.is_empty() {
        return (model, effort, None);
    }
    let mut why = Vec::new();
    let model = model.filter(|m| {
        let listed = models.iter().any(|x| x.id == *m);
        if !listed {
            why.push(format!(
                "既定のモデル「{m}」は、この working server の Codex にないため、使わずに起動しました。"
            ));
        }
        listed
    });
    let (shown, offered) = efforts_on(models, model.or(configured));
    let effort = effort.filter(|e| {
        let offers = offered.iter().any(|o| o == e);
        if !offers {
            why.push(format!(
                "既定の Effort「{e}」は、Codex（{shown}）では選べないため、使わずに起動しました。"
            ));
        }
        offers
    });
    (model, effort, (!why.is_empty()).then(|| why.concat()))
}

/// The line of a message a thread is named after: its first one that says something, not a command (`/…`, `!…`) nor
/// only files attached (`@path`).
pub(crate) fn name_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| {
        !l.is_empty() && !l.starts_with('/') && !l.starts_with('!') && !l.split_whitespace().all(|w| w.starts_with('@'))
    })
}

/// What an input waiting asks for: a text that starts with "!" is a command for the shell only from Gasho's screen.
fn kind_of(text: &str, shell: bool) -> InputKind<'_> {
    match input_kind(text) {
        InputKind::Shell(_) if !shell => InputKind::Message,
        kind => kind,
    }
}

/// Whether a turn of `turns` (thread/turns/list) started with `input` (its text and its images), sent at `at` (ms) or
/// after. The images tell apart inputs of the same text, and those of no text at all (an image alone).
fn sent_since(turns: &Value, input: &CodexInput, at: i64) -> bool {
    let turns = turns.get("data").and_then(Value::as_array).into_iter().flatten();
    turns
        .flat_map(|t| t.get("items").and_then(Value::as_array).into_iter().flatten())
        .filter(|i| str_at(i, "type") == Some("userMessage"))
        .filter(|i| i.get("startedAtMs").and_then(Value::as_i64).is_some_and(|s| s >= at))
        .any(|i| {
            let content = || i.get("content").and_then(Value::as_array).into_iter().flatten();
            let images = content()
                .filter(|c| str_at(c, "type") == Some("localImage"))
                .filter_map(|c| str_at(c, "path"));
            content().filter_map(|c| str_at(c, "text")).collect::<String>() == input.text
                && images.eq(input.images.iter().map(String::as_str))
        })
}

fn next_cursor(r: &Value) -> Option<String> {
    r.get("nextCursor")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(String::from)
}

/// The text a finished item passed through Gasho's g2_check (`arguments` holds it whole).
fn checked_card(item: &Value) -> Option<&str> {
    let ours = str_at(item, "type") == Some("mcpToolCall")
        && str_at(item, "server") == Some(crate::mcp::SERVER_NAME)
        && str_at(item, "tool") == Some(crate::g2::CHECK);
    (ours && str_at(item, "status") != Some("inProgress") && !tool_failed(item))
        .then(|| item.get("arguments"))
        .flatten()
        .and_then(|a| str_at(a, "source"))
}

/// The G2RUSL texts that `items` of a thread passed through g2_check.
fn cards_in(items: &[(String, Value)]) -> Cards {
    let mut cards = Cards::default();
    for source in items.iter().filter_map(|(_, item)| checked_card(item)) {
        cards.add(source.into());
    }
    cards
}

/// Adds a thread (in place of one with the same id); returns its serial.
fn add(inner: &mut Inner, id: &str, cwd: &str, name: Option<String>, launched_at: Option<i64>, account: &str) -> u64 {
    let at = launched_at.unwrap_or_else(now_ms);
    inner.serial += 1;
    let mut t = Thread {
        serial: inner.serial,
        info: session_info(id, cwd, at),
        launched_at: at,
        account: account.into(),
        usage: None,
        queue: VecDeque::new(),
        sending: false,
        auto_name: false,
        tools: Tools::default(),
        orchestration: Switched::default(),
        gassho_mode: false,
        gassho_told: false,
        gassho_telling: Arc::default(),
        subtask: None,
        access: Access::Read,
        permission: Permission::default(),
        permitted: false,
        permitting: Arc::default(),
        sandbox_policy: None,
        sandbox_problem: None,
        sandbox_check_gen: 0,
        materialized: false,
        hibernated: None,
        leaving: false,
        waking: false,
        resume_error: None,
        turn_id: None,
        last_turn_ended: None,
        spent: false,
        turns_started: 0,
        sent_text: None,
        said: None,
        pending: IndexMap::new(),
        notified: HashSet::new(),
        items: HashMap::new(),
        calls: IndexMap::new(),
        background: IndexMap::new(),
        was_active: false,
        told: HashSet::new(),
        resume_timer: None,
        resume_retry_ms: RETRY_MIN,
        transcript: None,
        cards: Cards::default(),
        order: Order::default(),
        loading: None,
        buffered: Vec::new(),
    };
    t.set_name(name);
    if let Some(old) = inner.threads.get_mut(id) {
        old.stop_resume_retry();
        *old = t;
    } else {
        inner.threads.insert(id.into(), t);
    }
    inner.serial
}

/// What a turn's end adds: the mark of an interrupted turn or the error of a failed one, and its Stop.
fn on_turn_end(t: &mut Thread, turn: &Value) -> Said {
    let id = str_at(turn, "id").map(String::from);
    if t.turn_id.is_some() && t.turn_id == id {
        t.turn_id = None;
    }
    t.last_turn_ended = id;
    t.items.clear();
    t.notified.clear();
    for (item_id, c) in t.calls.drain(..) {
        if let Some(command) = c.command {
            let title = first_line(Some(&Value::String(command.clone())), MAX_TASK_TITLE).unwrap_or_default();
            let task = BackgroundTask {
                command: Some(command),
                id: item_id.clone(),
                kind: BackgroundTaskKind::Shell,
                started_at: Some(Int(c.at)),
                title,
            };
            t.background.insert(item_id, task);
        }
    }
    t.info.last_activity_at = Some(Int(now_ms()));
    t.spent = codex_spent(turn);
    let appended = t.add_entries(entries_of_turn_end(turn));
    let mut events = Vec::new();
    let mut ended = None;
    match str_at(turn, "status") {
        Some("completed") => {
            let said = t.said.clone().or_else(|| last_agent_text(turn.get("items")));
            events.push(("Stop", event_summary(said.as_deref()), None));
            ended = said.filter(|s| !crate::js::trim(s).is_empty());
        }
        Some("failed") => events.push(("StopFailure", event_summary(error_message(turn)), None)),
        _ => {}
    }
    Said {
        appended,
        events,
        commands: Vec::new(),
        ended,
    }
}

fn hook_event(id: &str, cwd: &str, event: &str, summary: Option<String>, tool: Option<String>) -> HookEvent {
    HookEvent {
        at: Int(now_ms()),
        automatic: None,
        cwd: Some(cwd.into()),
        event: event.into(),
        notification: None,
        notification_type: (event == "Notification").then(|| "permission_prompt".to_string()),
        session_id: id.into(),
        summary,
        tool_name: tool,
    }
}

#[cfg(all(test, unix))]
mod tests;
