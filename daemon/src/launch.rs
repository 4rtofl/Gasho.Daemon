// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions Gasho starts itself (the parts of daemon.ts that 4rtofl/Gasho.Daemon#4 moves): starting Claude Code
// in a terminal of its own and answering what it asks while it starts, typing text into it (one input at a time,
// only while it is idle and nothing else has the keys), renaming it with /rename, ending and removing sessions,
// removing a worktree with the sessions in it, and the local control socket that `gasho-daemon session` and
// `gasho-daemon worktree` use. Typing while Claude works and the switches typed with an input (#15) go through
// daemon/busy.rs, Codex's sessions go to daemon/codex.rs (#6), and hibernation, forks and conversations opened again
// are asleep.rs's (#5).
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use gasho_protocol::{
    AgentDefault, AgentDefaults, AgentKind, CommandResult, DaemonToHub, EffortLevel, HubToDaemon, InputFile, Int,
    OrchestrationSettings, SessionInfo, SessionModel, SessionParent, SessionProfile, SessionStatus, SwitchField,
    WaitingInput,
};
use serde_json::{Map, Value, json};
use tokio::sync::{OnceCell, oneshot};
use tokio::time::Instant;

use crate::claude_tmp::{
    CLAUDE_TMP_MAX_AGE, PROCESS_TMP_DIR, is_process_tmp_name, is_session_id, made_for_running, own_dir,
    prepare_claude_tmp, remove_session_tmp, sweep_claude_tmp, uid,
};
use crate::control::{Handler, control_socket_of, failure, start_control_server};
use crate::daemon::Daemon;
use crate::daemon::busy::SwitchError;
use crate::daemon::plugin_work::STARTING;
use crate::git::worktree_of;
use crate::log;
use crate::managed::{
    ManagedSession, ManagedSessions, QueuedInput, is_alive, is_rename, random_uuid, read_saved, refused_command,
    rename_command, safe_file_name, session_name, shell_input_problem, signal, terminal_name,
};
use crate::mcp::StartOptions;
use crate::orchestration::not_given;
use crate::screen::{
    Screen, at_bottom, banner_model, bottom_lines, chrome_onboarding_open, clear_prompt_keys, dialog_open,
    home_trust_question, idle_resume_question, mcp_question_open, mode_shown, model_picker_options, notice_key,
    permission_prompt_re, prompt_box_at_bottom, prompt_box_height, prompt_box_lines, prompt_fast, prompt_holds,
    prompt_in_shell_mode, prompt_rule_ultracode, question_dialog, resume_question_open, resume_question_shown,
    screen_lines, status_line, switch_question, tasks_dialog_open, trust_prompt_re, trust_question, typed_in_box,
};
use crate::session_args::{
    SessionCommands, agent_worktree_args, chat_read_hooks, guard_hooks, prompt_hooks, question_hooks, session_commands,
    status_line_launch, user_status_line,
};
use crate::sessions::{AgentRow, list_agents, read_registry, session_status};
use crate::terminal::{BoxFuture, SessionTerminal, TerminalStart};
use crate::tool_hold::HeldTools;
use crate::util::{aside, by_name, filed, is_inside, js_len, named, now_ms, shown, terminal_label};
use crate::worktrees::{changes_problem, removable_worktree, remove_worktree, worktree_changes};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
/// A Claude Code that is starting is looked at this often for its first LAUNCH_FAST_FOR (its file most often has its
/// session id within half a second), then every LAUNCH_STEP.
const LAUNCH_FAST_STEP: Duration = Duration::from_millis(100);
const LAUNCH_FAST_FOR: Duration = Duration::from_secs(2);
const LAUNCH_STEP: Duration = Duration::from_millis(500);
/// `claude agents --json`, read on the side while Claude Code's file has no session id: not before this long after
/// the start, and started again no sooner than LAUNCH_STEP after the last one (it is a heavy process).
const LAUNCH_LIST_AFTER: Duration = Duration::from_secs(1);
/// Removing a session: how long Claude Code may take to end after SIGTERM (Remote Control sessions take a moment).
pub const REMOVE_WAIT: Duration = Duration::from_secs(8);
/// Removing a session: how long a Claude Code that was stopped may take to be gone, before its temporary folder is
/// removed.
const CLAUDE_END_WAIT: Duration = Duration::from_secs(2);
pub(crate) const MAX_INPUT: usize = 20_000;
/// Why an input longer than MAX_INPUT is refused.
pub(crate) const TOO_LONG: &str = "入力が長すぎます。20,000 文字までにしてください。";
/// How long the prompt box may take to let go of a text after Enter (see type_input).
pub const ENTER_WAIT: Duration = Duration::from_secs(8);
/// When it did not, how long to wait before looking at the box again.
const UNSURE_RETRY: Duration = Duration::from_secs(20);
/// …and how much of a hold of the tool calls is left at least when a key is pressed (#15).
const TOOL_HOLD_MARGIN: Duration = Duration::from_secs(1);
/// When nothing could be typed, how long to wait before trying again.
const RETRY: Duration = Duration::from_secs(5);
/// …for what gasho-daemon sends on its own, which waits while the prompt box holds text (someone may be typing).
const AUTO_RETRY: Duration = Duration::from_secs(30);
/// How long the Gasho server may take to answer worktree.name.
const NAMING_WAIT: Duration = Duration::from_secs(10);
/// After a slash command typed from Gasho, how long a panel it opens may take to show (Claude Code 2.1.337 shows one
/// within 0.4 s). A command that opens none is answered this much later.
const COMMAND_PANEL_WAIT: Duration = Duration::from_millis(1500);
/// …and how long one that shows later still counts as the command's: it is closed before the next input is typed.
const COMMAND_PANEL_LATE: Duration = Duration::from_secs(30);
/// What Claude Code's file says the session waits for while a command's panel (or another dialog of Claude Code's
/// own) has the keys. A permission request or a question says otherwise.
const DIALOG_OPEN: &str = "dialog open";
/// How long the screens read again (by a refresh, or after the states: see `read_states`) wait for a session's screen
/// (the reads before typing wait the terminal's own timeout, 15 s). A terminal host answers in milliseconds. The
/// screens are read every 3 s and after hooks, so a longer wait for a terminal that is stopped or swapped out would make
/// the next read late for every session.
const REFRESH_SCREEN_WAIT: Duration = Duration::from_secs(1);

/// Said with an input typed after Claude Code's question about resuming the conversation was answered (see flush_in).
const RESUMED_FOR_INPUT: &str = "次の返答は会話をすべて読み直すので、時間とトークンが多くかかります。";

/// Said when Claude Code's question about resuming the conversation keeps an input waiting, and gasho-daemon could not
/// answer it.
const RESUME_UNANSWERED: &str = "会話の再開の確認には Gasho から答えられません。ターミナルで Resume を選んでください。";

/// What a session waits for while Claude Code's question about resuming the conversation holds back its waiting input,
/// in a form gasho-daemon cannot answer (see launched_view).
fn resume_waiting_for(terminal: &str) -> String {
    format!(
        "会話の再開の確認で止まっています。gasho-daemon attach {terminal} でターミナルにつなぎ、Resume を選んでください。待っている入力は、答えたあとに送ります。"
    )
}

/// Why a session that had come back is hibernated again (see back_to_hibernation).
pub(crate) const ENDED_WITH_INPUTS: &str = "再開したあと、発言を入力する前に Claude Code が終了しました。";
pub(crate) const NO_TERMINAL: &str = "この working server では、セッションの端末を用意できないので、セッションを起動できません。gasho-daemon の doctor で確かめてください。";
/// 「回答を簡略化」 asked of a session whose Claude Code an older gasho-daemon started (ManagedSession::prompt_hook).
const NOT_TOLD: &str = "このセッションは前の gasho-daemon が起動したため、「回答を簡略化」をまだ Claude に伝えられません。休止から再開すると効きます。";
/// The same, of the Gassho mode.
const GASSHO_NOT_TOLD: &str = "このセッションは前の gasho-daemon が起動したため、合掌モードをまだ Claude に伝えられません。休止から再開すると効きます。";
/// Said when Claude Code asked about a folder's new MCP servers while starting, and was answered "not now".
pub(crate) const MCP_DECLINED: &str = "このフォルダーの .mcp.json にある MCP サーバーは、使わない設定にして起動しました（Claude Code の確認に「使わない」と答えました）。使うときは、端末で claude を起動して /mcp から有効にしてください。";
const CODEX_NO_CHROME: &str = "Claude in Chrome（--chrome）は、Claude Code のセッションでだけ使えます。";

/// What the daemon keeps of the sessions Gasho starts (the fields of daemon.ts's Daemon for them).
pub struct Launched {
    pub terminals: Arc<dyn SessionTerminal>,
    pub managed: Mutex<ManagedSessions>,
    /// One write of managed.json at a time (see save_managed).
    pub(crate) save_lock: tokio::sync::Mutex<()>,
    /// The PIDs of the Claude Codes Gasho is starting or has started in this run, and of one it is removing, until
    /// they end and `claude agents` no longer lists them. While one starts or is being removed, it is not among
    /// Gasho's sessions, and is still none started outside Gasho.
    pub own_pids: Mutex<HashSet<i64>>,
    /// The terminals that something types into now (an input, a look at the /model picker): one at a time. By
    /// terminal, not by id: /clear gives the session a new id meanwhile.
    pub(crate) flushing: Mutex<HashSet<String>>,
    /// Until when input must wait (after a try that could not type, or was not sure).
    pub(crate) settle_until: Mutex<HashMap<String, Instant>>,
    /// The terminals whose last input typed from Gasho was a slash command, and when (see close_command_panel).
    pub(crate) command_typed: Mutex<HashMap<String, Instant>>,
    /// When Claude was last seen working in each session (busy, or a tool call), by session id: a panel that opens
    /// after that is no command's (see flush_in).
    pub(crate) worked_at: Mutex<HashMap<String, Instant>>,
    /// The terminals whose waiting input is held back by Claude Code's question about resuming the conversation, in a
    /// form gasho-daemon cannot answer: their sessions are shown waiting on it until it is gone (see flush_in).
    pub(crate) resume_blocked: Mutex<HashSet<String>>,
    /// The answers to worktree.name that the Gasho server is to give, by request id.
    namings: Mutex<HashMap<String, oneshot::Sender<CommandResult>>>,
    /// The Gasho server's default effort level and model, for the launches that do not pass through it (the control
    /// socket). Empty from each connection on until it tells them.
    launch_defaults: Mutex<(Option<EffortLevel>, Option<SessionModel>)>,
    /// What every launch of Codex starts with (agent.defaults), from the Gasho server or the control socket. Empty from
    /// each connection on until it tells them.
    agent_defaults: Mutex<AgentDefaults>,
    /// The conversations being opened again, and until when that may take (see opening_claude_tmp).
    claude_tmp_opening: Mutex<HashMap<String, Instant>>,
    sweeping_claude_tmp: AtomicBool,
    /// The running sessions have been read: until then, the temporary folders are not cleaned up.
    pub sessions_read: AtomicBool,
    /// Set from when follow_new_ids gives a session its new id until the refresh has it: a list sent meanwhile would
    /// have neither of its ids.
    pub following_new_ids: AtomicBool,
    /// The status line's and the hook's commands of the sessions Gasho starts, chosen at the first launch.
    session_commands: OnceCell<SessionCommands>,
    /// The terminal host, whose relay and hook the sessions run.
    native_host: PathBuf,
    /// The plugin the sessions are started with (its skills, which session.skills lists too).
    pub plugin_dir: Option<PathBuf>,
    /// The gasho-daemon that runs Gasho's MCP server for the sessions (session_args::GashoMcp): the one that stays
    /// across updates. None when it is not known (the tests): the sessions are then started without it.
    pub mcp_program: Option<PathBuf>,
    /// How long the prompt box may take to let go of a text after Enter.
    pub enter_wait: Duration,
    /// How long a Claude Code started outside Gasho may take to end after SIGTERM (see end).
    pub end_wait: Duration,
    /// The sessions that sleep and come back, the forks, and the model names (asleep.rs, models.rs).
    pub asleep: crate::asleep::Asleep,
    /// The folders chats were started in (chat.rs), kept beside managed.json.
    pub chat_folders: crate::chat::ChatFolders,
    /// The sessions whose tab is pinned (daemon/pins.rs), kept beside managed.json.
    pub pins: crate::daemon::pins::Pins,
    /// The messages sent to a session at a time (daemon/scheduled.rs), kept beside managed.json.
    pub scheduled: crate::daemon::scheduled::Scheduled,
    /// The folders a session is starting in (daemon/starting.rs).
    pub(crate) starting: crate::daemon::starting::Starting,
}

impl Launched {
    pub fn new(
        terminals: Arc<dyn SessionTerminal>,
        file: PathBuf,
        native_host: PathBuf,
        plugin_dir: Option<PathBuf>,
    ) -> Launched {
        let chat_folders = crate::chat::ChatFolders::load(file.with_file_name("chat-folders.json"));
        let pins = crate::daemon::pins::Pins::load(file.with_file_name("pinned-sessions.json"));
        let scheduled =
            crate::daemon::scheduled::Scheduled::load(file.with_file_name("scheduled-messages.json"), now_ms());
        Launched {
            terminals,
            chat_folders,
            pins,
            scheduled,
            managed: Mutex::new(ManagedSessions::new(file)),
            save_lock: tokio::sync::Mutex::new(()),
            own_pids: Mutex::new(HashSet::new()),
            flushing: Mutex::new(HashSet::new()),
            settle_until: Mutex::new(HashMap::new()),
            command_typed: Mutex::new(HashMap::new()),
            worked_at: Mutex::new(HashMap::new()),
            resume_blocked: Mutex::new(HashSet::new()),
            namings: Mutex::new(HashMap::new()),
            launch_defaults: Mutex::new((None, None)),
            agent_defaults: Mutex::default(),
            claude_tmp_opening: Mutex::new(HashMap::new()),
            sweeping_claude_tmp: AtomicBool::new(false),
            sessions_read: AtomicBool::new(false),
            following_new_ids: AtomicBool::new(false),
            session_commands: OnceCell::new(),
            native_host,
            plugin_dir,
            mcp_program: None,
            enter_wait: ENTER_WAIT,
            end_wait: REMOVE_WAIT,
            asleep: crate::asleep::Asleep::default(),
            starting: Default::default(),
        }
    }
}

/// A CommandResult with nothing in it but `ok`.
pub fn result(ok: bool) -> CommandResult {
    CommandResult {
        account: None,
        automation_id: None,
        automation_runs: None,
        changes: None,
        cloneable: None,
        github_error: None,
        github_refs: None,
        resolved_git_hub_refs: None,
        folders: None,
        gone: None,
        conflict: None,
        ended: None,
        error: None,
        heading_id: None,
        history: None,
        in_use: None,
        login: None,
        stopped_turns: None,
        needs_trust: None,
        ok,
        path: None,
        queued: None,
        scheduled_id: None,
        session_id: None,
        setup_tools: None,
        skills: None,
        trust_warnings: None,
        unapplied: None,
        warning: None,
        written: None,
    }
}

/// A command that failed with `e`, which may be as a line of the log has it (`util::aside`): the person is shown all.
pub fn error(e: impl Into<String>) -> CommandResult {
    let e: String = e.into();
    CommandResult {
        error: Some(shown(&e)),
        ..result(false)
    }
}

/// What an input asked to switch that was not, each with why.
pub type Left = Vec<(SwitchField, String)>;

/// `r`, of an input that went without the switches `left`.
pub fn without(mut r: CommandResult, left: Left) -> CommandResult {
    for (field, why) in left {
        r.unapplied.get_or_insert_default().push(field);
        r.warning = Some(match r.warning {
            Some(w) => format!("{w} {why}"),
            None => why,
        });
    }
    r
}

/// The most characters an agent takes as a goal: Codex's `thread/goal/set` and Claude Code's /goal, which takes a longer
/// one for no message either.
const MAX_GOAL: usize = 4000;

/// Why `body` is sent as it is and not made the session's goal, if it is not.
fn no_goal(body: &str) -> Option<&'static str> {
    if body.is_empty() {
        Some("文が無いため、ゴールにしませんでした。")
    } else if body.starts_with(['/', '!']) {
        Some("コマンドはゴールにできないため、そのまま送りました。")
    } else {
        (js_len(body) > MAX_GOAL).then_some("ゴールは 4,000 文字までのため、メッセージとして送りました。")
    }
}

/// The parent a session remembers, by the id it has now (a parent Gasho started gets a new one at /clear).
pub fn parent_now(mg: &ManagedSessions, lb: &SessionParent) -> SessionParent {
    SessionParent {
        session_id: mg
            .find(&lb.session_id)
            .map_or_else(|| lb.session_id.clone(), |p| p.session_id.clone()),
        cwd: lb.cwd.clone(),
    }
}

/// Questions that Claude Code asks of its own while its file says `dialog open`, which no command typed from Gasho
/// opened and Esc would answer: the question about resuming an old, long conversation (Esc dismisses or answers it,
/// before gasho-daemon can answer it as it should), the question about a folder's MCP servers, a permission dialog.
fn other_question_open(screen: &str) -> bool {
    resume_question_shown(screen)
        || mcp_question_open(screen)
        || crate::dialogs::permission_dialog(screen).is_some()
        || at_bottom(screen, permission_prompt_re(), 15)
}

const UNKNOWN_PROFILE: &str = "この gasho-daemon は、その起動の設定を知りません。gasho-daemon を更新してください。";
const HANDED_ON: &str = "このセッションの作業は、利用枠の上限のため、ほかのセッションに引き継いでいます。続きは、引き継いだセッションに送ってください。";
pub(crate) const CHAT_NO_ORCHESTRATION: &str = "チャットのセッションでは、オーケストレーションを使えません。";

/// Antigravity's, or Qwen Code's.
fn flavor_of(kind: AgentKind) -> &'static crate::antigravity::Flavor {
    if kind == AgentKind::Qwen {
        &crate::antigravity::QWEN
    } else {
        &crate::antigravity::ANTIGRAVITY
    }
}

/// The word a protocol enum is written as ("high", "opus").
pub(crate) fn word<T: serde::Serialize>(v: &T) -> Option<String> {
    serde_json::to_value(v).ok()?.as_str().map(String::from)
}

/// What happened to the switches asked for with an input (`id`: the request of the input that was handled).
/// What a session's file says now, over what the last refresh found (Daemon::files_now).
struct FileSays {
    name: Option<String>,
    status: Option<SessionStatus>,
}

#[derive(Debug, Default)]
pub struct InputOutcome {
    pub id: Option<String>,
    pub warnings: Vec<String>,
    pub unapplied: Vec<SwitchField>,
    /// Nothing was typed: the next input asks for the orchestration tools, which the session does not have.
    pub(crate) asks_for_tools: bool,
}

/// See type_input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TypeResult {
    Sent,
    NotTyped,
    Unsure,
}

/// A Claude Code that started (see start_claude), or why not.
pub struct ClaudeStarted {
    pub session_id: String,
    pub terminal: String,
    pub pid: i64,
    /// Claude Code asked how to resume an old, long session, and was answered with Esc (the full session, as it is).
    pub resume_asked: bool,
    pub mcp_declined: bool,
    /// ManagedSession::reads_attachments.
    pub reads_attachments: bool,
}

pub struct StartFailed {
    pub error: String,
    pub needs_trust: Option<Vec<String>>,
    /// `needs_trust` is about a fork's worktree (fork_mark.rs), and not Claude Code's own question about the folder.
    pub fork: bool,
}

impl From<String> for StartFailed {
    fn from(error: String) -> StartFailed {
        StartFailed {
            error,
            needs_trust: None,
            fork: false,
        }
    }
}

/// What a Claude Code that is starting is answered when it asks whether to trust its folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Trust {
    /// Nothing: it is stopped, and StartFailed::needs_trust has what it pointed out.
    #[default]
    No,
    /// The same, for the person to be asked with all that it pointed out. It just fails when that cannot be read, or
    /// when it asked to trust the home folder too: no answer of theirs would start it.
    Ask,
    /// That the folder is trusted, as long as it points out just this, which the person was asked with.
    Shown(Vec<String>),
    /// That it is trusted, as the person said on the screen or in a plugin.
    Yes,
    /// The same, without them having been asked about what the folder has now (`--trust`, the daemon on its own): it
    /// is not their yes to a fork's worktree.
    Unseen,
}

impl From<bool> for Trust {
    fn from(trust: bool) -> Trust {
        if trust { Trust::Yes } else { Trust::No }
    }
}

/// The fork's worktree whose yes is to be kept once a session has started in `dir` (none: nothing to keep). Err:
/// nothing is to start there, as the person has not said yes to it (fork_mark.rs).
pub(crate) async fn fork_asked(
    dir: &Path,
    trust: &Trust,
) -> Result<Option<crate::fork_mark::Unconfirmed>, StartFailed> {
    let Some(fork) = crate::fork_mark::unconfirmed(dir).await? else {
        return Ok(None);
    };
    let said_yes = match trust {
        Trust::Yes => true,
        Trust::Shown(shown) => *shown == fork.warnings,
        Trust::No | Trust::Ask | Trust::Unseen => false,
    };
    if said_yes {
        return Ok(Some(fork));
    }
    Err(StartFailed {
        error: crate::fork_mark::UNCONFIRMED.into(),
        needs_trust: Some(fork.warnings),
        fork: true,
    })
}

/// What a launch is answered with when nothing started.
pub(crate) fn not_launched(f: StartFailed) -> CommandResult {
    CommandResult {
        needs_trust: f.needs_trust.is_some().then_some(true),
        trust_warnings: f.needs_trust,
        ..error(f.error)
    }
}

/// Which session ids a Claude Code that is starting is taken as started with (see ClaudeStart::accept).
pub type Accept = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// How a Claude Code that is starting is waited for (see start_claude).
#[derive(Default)]
pub struct ClaudeStart {
    pub claude_args: Vec<String>,
    pub resuming: bool,
    pub trust: Trust,
    /// Start it with `--chrome` (Claude in Chrome); its first explanation of it is closed with Enter.
    pub chrome: bool,
    /// Start it as a chat (chat::claude_chat_args), without the plugin and the rule about worktrees.
    pub chat: bool,
    /// Which session id it is taken as started with (none: any). A fork never takes the session it was forked from.
    pub accept: Option<Accept>,
    /// The account of Claude Code it runs with (accounts.rs); the default when None.
    pub account: Option<String>,
    /// What else it is given (ManagedSession::start_options).
    pub options: StartOptions,
}

/// A session that is starting, in a line of the log: its name in quotes, and in the files its terminal, as it has no id
/// yet.
fn quoted(name: &str, terminal: &str) -> String {
    format!(
        "\"{}\"{}",
        aside(name),
        filed(format!(" ({})", terminal_label(terminal)))
    )
}

async fn sleep(d: Duration) {
    tokio::time::sleep(d).await;
}

impl Daemon {
    pub(crate) fn l(&self) -> &Launched {
        &self.launched
    }

    pub(crate) fn managed(&self) -> std::sync::MutexGuard<'_, ManagedSessions> {
        self.launched.managed.lock().unwrap()
    }

    /// Saves managed.json: one write at a time, each of the sessions as they are when it runs, so that two changes
    /// close together are both kept. Written next to the file and renamed over it, so that an exit while writing
    /// leaves the last one.
    pub async fn save_managed(&self) {
        if let Err(e) = self.try_save_managed().await {
            log!("could not save {} {e}", self.managed().file.display());
        }
    }

    /// Saves managed.json as save_managed does, and tells whether that worked.
    pub async fn try_save_managed(&self) -> std::io::Result<()> {
        let _one = self.l().save_lock.lock().await;
        let (file, text, ran) = {
            let m = self.managed();
            // A session's earlier conversations (before /clear) first: one may be a session of its own by now.
            let earlier = m.all().flat_map(|s| {
                s.previous_ids
                    .iter()
                    .flatten()
                    .map(|id| (id.clone(), s.account.clone()))
            });
            let now = m.all().map(|s| (s.session_id.clone(), s.account.clone()));
            let ran: Vec<_> = earlier.chain(now).collect();
            (m.file.clone(), m.saved_text(), ran)
        };
        self.accounts.note_conversations(ran);
        let write = || -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                gasho_os::fs::create_private_dir_all(dir)?;
            }
            let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
            crate::terminal::write_private(&tmp, &text)?;
            std::fs::rename(&tmp, &file)
        };
        write()
    }

    /// The tracked information of a session, as the last refresh found it.
    pub(crate) fn tracked_info(&self, id: &str) -> Option<SessionInfo> {
        self.state.lock().unwrap().tracked.get(id).cloned()
    }

    /// The sessions started before this daemon: those whose Claude Code and terminal still run are kept, and those
    /// hibernated, which stay until they are used (#5).
    pub async fn load_managed(self: &Arc<Self>) {
        let file = self.managed().file.clone();
        let Some(saved) = read_saved(&file) else { return };
        let live = self.l().terminals.live().await;
        let mut listed: Option<Option<Vec<AgentRow>>> = None;
        let mut in_zellij: Option<HashSet<String>> = None;
        for mut m in saved {
            // Also for a fork that ended meanwhile: it can be opened again. Under /clear, the id it was forked under is
            // its first.
            if let Some(at) = m.forked_at() {
                let id = m.previous_ids.as_ref().and_then(|p| p.first()).unwrap_or(&m.session_id);
                self.remember_fork(id, at);
            }
            let pid = m.pid.0;
            let keep = if m.hibernated.is_some() {
                // Nothing of it runs: it stays until it is used.
                true
            } else if m.woken_from.is_some() && !(is_alive(pid) && live.get(&m.terminal).is_some_and(|h| h.pid == pid))
            {
                // A terminal slow to answer is missing from `live`: its Claude Code still runs, and must not get a
                // second one.
                if listed.is_none() {
                    listed = Some(self.list_claude(m.account.as_deref()).await.ok());
                }
                let rows = listed.as_ref().unwrap();
                if !(is_alive(pid) && rows.as_ref().is_none_or(|r| r.iter().any(|x| x.pid == Some(Int(pid))))) {
                    // It ended before the inputs kept for it were typed: they wait for it to come back once more.
                    m.hibernated = m.woken_from.take();
                }
                true
            } else if !is_alive(pid) {
                false
            } else if !m.zellij {
                live.get(&m.terminal).is_some_and(|h| h.pid == pid)
            } else {
                if in_zellij.is_none() {
                    in_zellij = Some(self.l().terminals.zellij_sessions().await);
                }
                let found = in_zellij.as_ref().unwrap().contains(&m.terminal);
                if found {
                    self.l().terminals.use_zellij(&m.terminal);
                }
                found
            };
            if keep {
                self.managed().add_loaded(m);
            } else if m.inputs_read() > 0 {
                // As when a session ends while gasho-daemon runs: what waited for it goes with it.
                log!(
                    "{} no longer runs; dropping the {} input(s) that waited for it",
                    named(&m.name, &m.session_id),
                    m.inputs_read()
                );
            }
        }
        for id in self.hibernated_ids() {
            self.settle_hibernated(&id, &live, &mut listed).await;
        }
        self.save_managed().await;
        let (old, kept) = {
            let mg = self.managed();
            let old = mg.all().filter(|m| m.zellij).count();
            let kept: HashSet<String> = mg
                .all()
                .filter_map(|m| match &m.hibernated {
                    Some(h) => h.resuming_in.clone(),
                    None => Some(m.terminal.clone()),
                })
                .collect();
            (old, kept)
        };
        if old > 0 {
            log!(
                "{old} session(s) started by gasho-daemon 0.10 or before still run in zellij; they are used through zellij until they end"
            );
        }
        // Not closed: a terminal that no record names may still be someone's work (`gasho-daemon attach` shows it).
        for (name, h) in &live {
            if !kept.contains(name) {
                log!(
                    "terminal {} (pid {}, {}) is not one of the sessions Gasho keeps; it is left as it is",
                    terminal_label(name),
                    h.pid,
                    h.cwd
                );
            }
        }
        // One at a time: long conversations take memory to read.
        for id in self.hibernated_ids() {
            self.track_hibernated(&id).await;
        }
    }

    /// The sessions started from Gasho that are hibernated.
    pub(crate) fn hibernated_ids(&self) -> Vec<String> {
        self.managed()
            .all()
            .filter(|m| m.hibernated.is_some())
            .map(|m| m.session_id.clone())
            .collect()
    }

    fn attachments_of(&self, session_id: &str) -> PathBuf {
        self.cfg.attachments_dir.join(session_id)
    }

    /// The attachment folders of a session started from Gasho: of its id, and of the ids it had before /clear.
    pub(crate) fn attachments_of_session(&self, m: &ManagedSession) -> Vec<PathBuf> {
        std::iter::once(&m.session_id)
            .chain(m.previous_ids.iter().flatten())
            .map(|id| self.attachments_of(id))
            .collect()
    }

    /// The attachment folders whose files a session's conversation may show (media.get): those of a session started
    /// from Gasho, by any id it has had, or the one of a session of another agent. None for any other session, which has
    /// none.
    pub(crate) fn attachment_dirs(&self, session_id: &str) -> Vec<PathBuf> {
        if let Some(m) = self.managed().find(session_id) {
            return self.attachments_of_session(m);
        }
        if self.codex.cwd_of(session_id).is_some() || self.acp_has(session_id) {
            return vec![self.attachments_of(session_id)];
        }
        Vec::new()
    }

    /// Removes attachment folders of sessions that are no longer running from Gasho (Codex's sessions among them).
    pub fn prune_attachments(&self) {
        let Ok(entries) = std::fs::read_dir(&self.cfg.attachments_dir) else {
            return;
        };
        let kept: HashSet<String> = self
            .managed()
            .all()
            .flat_map(|m| std::iter::once(m.session_id.clone()).chain(m.previous_ids.iter().flatten().cloned()))
            .chain(self.codex.sessions().into_iter().map(|s| s.session_id))
            .chain(self.antigravity.sessions().into_iter().map(|s| s.session_id))
            .chain(self.qwen.sessions().into_iter().map(|s| s.session_id))
            .chain(self.codex_acp.sessions().into_iter().map(|s| s.session_id))
            .collect();
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if is_session_id(&name) && !kept.contains(&name) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    /// Starts the control socket, through which `gasho-daemon session …` and `worktree …` reach this daemon.
    pub async fn start_control(self: &Arc<Self>) {
        let file = control_socket_of(&self.cfg.state_dir);
        let d = self.clone();
        let handler: Handler = Arc::new(move |req| {
            let d = d.clone();
            Box::pin(async move { d.on_control(req).await })
        });
        match start_control_server(&file, handler).await {
            Ok(()) => log!("gasho-daemon session … is answered on {}", file.display()),
            Err(e) => log!("no control socket, so gasho-daemon session … cannot reach this daemon {e}"),
        }
    }

    /// The messages of the Gasho server that this part answers; the others are given back.
    pub fn on_launch_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let (request_id, work): (String, BoxFuture<'static, CommandResult>) = match m {
            H::LaunchDefaults { effort, model } => {
                *self.l().launch_defaults.lock().unwrap() = (
                    effort.filter(|e| *e != EffortLevel::Unrecognized),
                    launch_model(model).map(SessionModel),
                );
                return None;
            }
            H::AgentDefaults { defaults } => {
                *self.l().agent_defaults.lock().unwrap() = defaults;
                return None;
            }
            H::OrchestrationSettings { settings } => {
                self.guide_by(settings);
                return None;
            }
            H::AppFeatures { features } => {
                self.apps_take(&features);
                return None;
            }
            H::WorktreeNameResult { request_id, result } => {
                if let Some(tx) = self.l().namings.lock().unwrap().remove(&request_id) {
                    let _ = tx.send(result);
                }
                return None;
            }
            H::SessionLaunch {
                request_id,
                cwd,
                name,
                trust,
                agent,
                effort,
                model,
                profile,
                account,
                tables,
                browser,
                g2rusl,
                orchestration,
                gassho_mode,
            } => {
                let d = self.clone();
                let options = StartOptions {
                    tables: tables == Some(true),
                    browser: browser == Some(true),
                    g2rusl: g2rusl == Some(true),
                    orchestration: orchestration == Some(true),
                    gassho_mode: gassho_mode == Some(true),
                    ..StartOptions::default()
                };
                // The screen's effort level is one of Claude Code's: Codex started from it goes on at its own default.
                let effort = effort
                    .filter(|e| *e != EffortLevel::Unrecognized && agent != Some(AgentKind::Codex))
                    .as_ref()
                    .and_then(word);
                let model = if matches!(agent, None | Some(AgentKind::Claude)) {
                    launch_model(model)
                } else {
                    // One of the agent's own models. An alias of Claude Code's names none of them, and is left as it was
                    // before a launch took them (canLaunchAgentModel): a plugin may send one with any agent.
                    model.filter(|m| crate::model_catalog::alias(m).is_none()).map(|m| m.0)
                };
                (
                    request_id,
                    Box::pin(async move {
                        d.launch_with_profile(
                            &cwd,
                            name.as_deref(),
                            (trust == Some(true)).into(),
                            agent,
                            false,
                            effort.as_deref(),
                            model.as_deref(),
                            None,
                            profile,
                            account.as_deref(),
                            options,
                            None,
                        )
                        .await
                    }),
                )
            }
            H::SessionHandoff {
                request_id,
                session_id,
                handoff,
                to,
            } => {
                let d = self.clone();
                (
                    request_id,
                    Box::pin(async move { d.answer_handoff(&session_id, &handoff, to).await }),
                )
            }
            H::SessionTrustFolder {
                request_id,
                session_id,
                trust_request,
                trust,
            } => {
                let d = self.clone();
                (
                    request_id,
                    Box::pin(async move { d.answer_trust_request(&session_id, &trust_request, trust).await }),
                )
            }
            H::SessionInput {
                request_id,
                session_id,
                text,
                model,
                effort,
                ultracode,
                fast,
                agent_model,
                agent_effort,
                files,
                simplify,
                gassho_mode,
                plan,
                goal,
                orchestration,
                ..
            } => {
                let d = self.clone();
                let id = request_id.clone();
                let switches = Switches {
                    model,
                    effort,
                    ultracode,
                    fast,
                    agent_model,
                    agent_effort,
                    simplify,
                    gassho_mode,
                    plan,
                    goal: goal == Some(true),
                    orchestration,
                };
                (
                    request_id,
                    Box::pin(async move {
                        d.input(&id, &session_id, &text, switches, files.unwrap_or_default())
                            .await
                    }),
                )
            }
            H::SessionCancelInput {
                request_id,
                session_id,
                input_id,
            } => {
                let d = self.clone();
                (
                    request_id,
                    Box::pin(async move { d.cancel_input(&session_id, &input_id).await }),
                )
            }
            H::SessionRename {
                request_id,
                session_id,
                name,
            } => {
                let d = self.clone();
                let id = request_id.clone();
                (
                    request_id,
                    Box::pin(async move { d.rename(&session_id, &name, &id).await }),
                )
            }
            H::SessionPin {
                request_id,
                session_id,
                pinned,
            } => {
                let d = self.clone();
                (request_id, Box::pin(async move { d.pin(&session_id, pinned) }))
            }
            H::ScheduleCreate {
                request_id,
                session_id,
                text,
                send_at,
            } => {
                let r = self.schedule_create(&session_id, &text, *send_at, InputFrom::Scheduled);
                (request_id, Box::pin(async move { r }))
            }
            H::ScheduleEdit {
                request_id,
                id,
                send_at,
            } => {
                let r = self.schedule_edit(&id, *send_at);
                (request_id, Box::pin(async move { r }))
            }
            H::ScheduleCancel { request_id, id } => {
                let r = self.schedule_cancel(&id);
                (request_id, Box::pin(async move { r }))
            }
            H::SessionRemove {
                request_id, session_id, ..
            } => {
                let d = self.clone();
                (request_id, Box::pin(async move { d.remove(&session_id).await }))
            }
            H::SessionEnd {
                request_id,
                session_ids,
            } => {
                let d = self.clone();
                (request_id, Box::pin(async move { d.end(&session_ids).await }))
            }
            H::WorktreeRemove {
                request_id,
                path,
                branch,
                force,
                pushed,
                ..
            } => {
                let d = self.clone();
                (
                    request_id,
                    Box::pin(async move {
                        d.remove_worktree(
                            &path,
                            branch.as_deref(),
                            force == Some(true),
                            &pushed.unwrap_or_default(),
                        )
                        .await
                    }),
                )
            }
            other => return Some(other),
        };
        let d = self.clone();
        tokio::spawn(async move {
            let result = work.await;
            d.hub.send(DaemonToHub::CommandResult { request_id, result });
        });
        None
    }

    /// The Gasho server connected again: it tells its defaults again, if it has them.
    pub fn launch_on_ready(&self) {
        *self.l().launch_defaults.lock().unwrap() = (None, None);
        *self.l().agent_defaults.lock().unwrap() = AgentDefaults::default();
        self.guide_by(OrchestrationSettings::default());
        self.apps_take(&[]);
    }

    // ---- starting a session ----

    /// An ordinary session with the default account (launch_with_profile without a profile or an account).
    #[cfg(all(test, unix))]
    #[allow(clippy::too_many_arguments)]
    pub async fn launch(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        trust: bool,
        agent: Option<AgentKind>,
        chrome: bool,
        effort: Option<&str>,
        model: Option<&str>,
        launched_by: Option<&str>,
    ) -> CommandResult {
        self.launch_with_profile(
            cwd,
            name,
            trust.into(),
            agent,
            chrome,
            effort,
            model,
            launched_by,
            None,
            None,
            StartOptions::default(),
            None,
        )
        .await
    }

    /// Whether a session started with `profile` in `cwd` is a chat (chat.rs): also one in a chat's folder.
    fn is_chat_start(&self, profile: Option<SessionProfile>, cwd: &str) -> bool {
        profile.is_some()
            || self
                .l()
                .chat_folders
                .contains(&crate::util::resolve(Path::new(cwd)).to_string_lossy())
    }

    /// The effort level and the model picked in Gasho for Claude Code's sessions (launch.defaults).
    pub(crate) fn launch_defaults(&self) -> (Option<EffortLevel>, Option<SessionModel>) {
        self.l().launch_defaults.lock().unwrap().clone()
    }

    /// A session of Codex, Antigravity or Qwen Code (`kind`), on `model` and at `effort` if given (nothing starts with a
    /// `model` it does not offer), else on the `defaults` that it offers. The rest is as launch_with_profile takes it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn launch_agent(
        self: &Arc<Self>,
        kind: AgentKind,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        model: Option<&str>,
        defaults: Option<AgentDefault>,
        launched_by: Option<&str>,
        profile: Option<SessionProfile>,
        account: Option<&str>,
        mut options: StartOptions,
    ) -> CommandResult {
        if profile == Some(SessionProfile::Unrecognized) {
            return error(UNKNOWN_PROFILE);
        }
        let _starting = self.l().starting.begin(cwd);
        options.tables |= launched_by.is_some_and(|id| self.has_tables(id));
        options.g2rusl |= launched_by.is_some_and(|id| self.has_g2rusl(id));
        let account = match self.account_to_start(Some(kind), account, None) {
            Ok(a) => a,
            Err(e) => return error(e),
        };
        let chat = self.is_chat_start(profile, cwd);
        if options.orchestration && (chat || kind == AgentKind::Qwen) {
            return error(if chat {
                CHAT_NO_ORCHESTRATION
            } else {
                "Qwen Code のセッションでは、オーケストレーションを使えません。Claude Code・Codex・Antigravity のどれかで始めてください。"
            });
        }
        let defaults = defaults.as_ref();
        if kind == AgentKind::Codex {
            return self
                .launch_codex(
                    cwd,
                    name,
                    effort,
                    model,
                    defaults,
                    launched_by,
                    chat,
                    &options,
                    Some(account),
                )
                .await;
        }
        // Qwen Code has no accounts (account_to_start refuses one asked for).
        let account = (kind == AgentKind::Antigravity).then_some(account);
        self.launch_antigravity(
            flavor_of(kind),
            cwd,
            name,
            effort,
            model,
            defaults,
            launched_by,
            chat,
            &options,
            account,
        )
        .await
    }

    /// `effort` is the level as the agent names it: one of Claude Code's (checked already), or one Codex checks against
    /// its model. `model`: Claude Code's as its --model takes it (an alias such as sonnet, or a model's name), another
    /// agent's by the id it lists it under: with one it does not list, nothing starts.
    /// `profile`: a chat (chat.rs) of Claude Code, Codex or Antigravity; a session started in a chat's folder is one too.
    /// `account`: the account of Claude Code (of Codex) to start with (Daemon::account_to_start); the default when None.
    /// `options`: what else it is given, kept with the session. One launched from a session with the tables or the
    /// interactive cards of a reply (`launched_by`) has them too; the orchestration and the browser tools are only given
    /// when asked for, not to a chat, and not to Qwen Code, whose sessions are given no tool that gasho-daemon answers.
    /// `reaction`: the automation that starts it when it runs (ManagedSession::reaction_id); only Claude Code's are.
    #[allow(clippy::too_many_arguments)]
    pub async fn launch_with_profile(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        trust: Trust,
        agent: Option<AgentKind>,
        chrome: bool,
        effort: Option<&str>,
        model: Option<&str>,
        launched_by: Option<&str>,
        profile: Option<SessionProfile>,
        account: Option<&str>,
        mut options: StartOptions,
        reaction: Option<&str>,
    ) -> CommandResult {
        // A profile this version does not know is not started as an ordinary session.
        if profile == Some(SessionProfile::Unrecognized) {
            return error(UNKNOWN_PROFILE);
        }
        if let Some(kind @ (AgentKind::Codex | AgentKind::Antigravity | AgentKind::Qwen)) = agent {
            return if chrome {
                error(match kind {
                    AgentKind::Codex => CODEX_NO_CHROME.to_string(),
                    _ => format!(
                        "{} のセッションは、Claude in Chrome つきでは起動できません。",
                        flavor_of(kind).name
                    ),
                })
            } else {
                let fork = match fork_asked(&crate::util::resolve(Path::new(cwd)), &trust).await {
                    Ok(fork) => fork,
                    Err(f) => return not_launched(f),
                };
                let defaults = self.agent_default(kind);
                let launched = self
                    .launch_agent(
                        kind,
                        cwd,
                        name,
                        effort,
                        model,
                        defaults,
                        launched_by,
                        profile,
                        account,
                        options,
                    )
                    .await;
                if let Some(fork) = fork.filter(|_| launched.ok) {
                    fork.confirm().await;
                }
                launched
            };
        }
        let _starting = self.l().starting.begin(cwd);
        options.tables |= launched_by.is_some_and(|id| self.has_tables(id));
        options.g2rusl |= launched_by.is_some_and(|id| self.has_g2rusl(id));
        let account = match self.account_to_start(agent, account, None) {
            Ok(a) => a,
            Err(e) => return error(e),
        };
        let chat = self.is_chat_start(profile, cwd);
        if chat && chrome {
            return error("チャットのセッションは、Claude in Chrome つきでは起動できません。");
        }
        if options.orchestration && chat {
            return error(CHAT_NO_ORCHESTRATION);
        }
        // Not a chat's, as start_claude gives it.
        options.browser &= !chat;
        // An agent this version does not know is not started as Claude Code.
        if agent == Some(AgentKind::Unrecognized) {
            return error("この gasho-daemon は、そのエージェントを起動できません。gasho-daemon を更新してください。");
        }
        if !self.state.lock().unwrap().can_launch {
            return error(NO_TERMINAL);
        }
        let dir = crate::util::resolve(Path::new(cwd));
        if !tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
            return error(format!("フォルダーがありません：{}", dir.display()));
        }
        let dir_text = dir.to_string_lossy().into_owned();
        // Without a name, "<folder>-gasho" until the first message names it (#15).
        let given = name.map(str::trim).filter(|n| !n.is_empty());
        let auto_name = given.is_none();
        let rc_name = given.map(String::from).unwrap_or_else(|| {
            format!(
                "{}-gasho",
                dir.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            )
        });
        let mut claude_args = Vec::new();
        if let Some(m) = model {
            claude_args.extend(["--model".to_string(), m.to_string()]);
        }
        if let Some(e) = effort {
            claude_args.extend(["--effort".to_string(), e.to_string()]);
        }
        let started = self
            .start_claude(
                &dir_text,
                &rc_name,
                ClaudeStart {
                    claude_args,
                    trust,
                    chrome,
                    chat,
                    account: Some(account.clone()),
                    options: options.clone(),
                    ..ClaudeStart::default()
                },
                None,
            )
            .await;
        let started = match started {
            Ok(s) => s,
            Err(f) => return not_launched(f),
        };
        let parent = launched_by.and_then(|id| self.parent_at(id));
        let mut m = ManagedSession::new(&started.session_id, &started.terminal, started.pid, &dir_text, &rc_name);
        m.auto_name = auto_name;
        m.chrome = chrome;
        m.launched_by = parent;
        m.account = Some(account);
        m.set_start_options(options);
        m.reaction_id = reaction.map(String::from);
        if chat {
            m.profile = Some("chat".into());
            m.reads_attachments = started.reads_attachments;
            self.l().chat_folders.add(&dir_text);
        }
        // Claude Code goes on with --effort after /clear too, which nothing says then.
        let effort = effort.and_then(|e| e.parse::<EffortLevel>().ok());
        if let Some(e) = effort.as_ref().and_then(word) {
            m.set_effort(&e);
        }
        self.managed().add(m);
        self.save_managed().await;
        self.refresh_wait().await;
        // Until its transcript or its screen says one, its effort level is the one it was started with. Only once it
        // is tracked: a refresh that listed the sessions before it started would forget it again.
        if self.started_with_effort(&started.session_id, effort).await {
            self.emit_sessions();
        }
        // A folder trusted just now is one to offer from now on.
        let d = self.clone();
        tokio::spawn(async move { d.refresh_folders().await });
        CommandResult {
            session_id: Some(started.session_id),
            warning: started.mcp_declined.then(|| MCP_DECLINED.to_string()),
            ..result(true)
        }
    }

    /// Whether the session `id` (one Gasho started, of any agent) was started with the tables of a reply: a session
    /// launched from it has them too.
    fn has_tables(&self, id: &str) -> bool {
        self.managed().find(id).is_some_and(|m| m.tables)
            || self.codex.has_tables(id)
            || self.antigravity.has_tables(id)
            || self.qwen.has_tables(id)
    }

    /// Whether the session `id` (one Gasho started, of any agent) was started with the browser tools.
    pub(crate) fn has_browser(&self, id: &str) -> bool {
        self.managed().find(id).is_some_and(|m| m.browser)
            || self.codex.has_browser(id)
            || self.antigravity.has_browser(id)
            || self.qwen.has_browser(id)
            || self.codex_acp.has_browser(id)
    }

    /// Whether it was started with the interactive cards of a reply, as has_tables.
    fn has_g2rusl(&self, id: &str) -> bool {
        self.managed().find(id).is_some_and(|m| m.g2rusl)
            || self.codex.has_g2rusl(id)
            || self.antigravity.has_g2rusl(id)
            || self.qwen.has_g2rusl(id)
    }

    /// What the start of the session `id` asked for besides the orchestration tools and what a subtask is kept to: one
    /// that goes on with its work starts with the same.
    pub(crate) fn start_options_of(&self, id: &str) -> StartOptions {
        let acp = self.acp_of(id);
        StartOptions {
            no_screen: self.managed().find(id).is_some_and(|m| m.no_screen)
                || self.codex.has_no_screen(id)
                || acp.is_some_and(|a| a.has_no_screen(id)),
            tables: self.has_tables(id) || acp.is_some_and(|a| a.has_tables(id)),
            browser: self.has_browser(id),
            g2rusl: self.has_g2rusl(id) || acp.is_some_and(|a| a.has_g2rusl(id)),
            ..StartOptions::default()
        }
    }

    /// The tools of Gasho's MCP server that a session started now is given: the figures' and the steps', and the screen
    /// tools while there is a Senju (screen_ready). Never the tables nor the interactive cards of a reply, the
    /// orchestration tools nor the browser tools: only a start that asks for them gives them (Tools::asked).
    pub(crate) fn mcp_tools(&self) -> crate::mcp::Tools {
        crate::mcp::Tools {
            screen: self.screen_ready(),
            ..crate::mcp::Tools::ALL
        }
    }

    /// Gasho's MCP server, for a session that starts now, when the program that runs it is known.
    pub(crate) fn gasho_mcp(&self) -> Option<crate::session_args::GashoMcp> {
        let program = self.l().mcp_program.clone()?;
        Some(crate::session_args::GashoMcp {
            program,
            tools: self.mcp_tools(),
            screen: None,
        })
    }

    /// The session `id` names (one Gasho started, also by an id it had before /clear, a thread of Codex's, or another
    /// this daemon tracks), as a parent remembers it: its id and folder now. None when it is not known: its folder
    /// cannot be told then.
    pub fn parent_at(&self, id: &str) -> Option<SessionParent> {
        let found = self.managed().find(id).map(|m| (m.session_id.clone(), m.cwd.clone()));
        let found = found.or_else(|| {
            let cwd = self
                .tracked_info(id)
                .map(|info| info.cwd)
                .filter(|cwd| !cwd.is_empty())
                .or_else(|| self.codex.cwd_of(id))
                .or_else(|| self.antigravity.cwd_of(id))
                .or_else(|| self.qwen.cwd_of(id))
                .or_else(|| self.codex_acp.cwd_of(id))?;
            Some((id.to_string(), cwd))
        });
        let Some((session_id, cwd)) = found else {
            log!("a session was launched from {id}, which gasho-daemon does not know; it has no parent");
            return None;
        };
        Some(SessionParent { session_id, cwd })
    }

    /// Starts `claude --remote-control=<rc_name> [claude_args…]` in `dir` in a new terminal, and waits until Claude
    /// Code's file (or `claude agents`) has it with a session id. Claude Code's question whether to trust the folder is
    /// answered with yes only as `trust` says; otherwise nothing is started, and `needs_trust` says why. Its
    /// question about the folder's new MCP servers is answered with Esc. On failure, the terminal is closed.
    pub async fn start_claude(
        self: &Arc<Self>,
        dir: &str,
        rc_name: &str,
        mut o: ClaudeStart,
        terminal: Option<String>,
    ) -> Result<ClaudeStarted, StartFailed> {
        // Every way Claude Code starts comes through here: a launch, a fork, a conversation opened again, a wake.
        let fork = fork_asked(Path::new(dir), &o.trust).await?;
        if fork.is_some() {
            // Their one yes answers Claude Code too, should it ask.
            o.trust = Trust::Yes;
        }
        let terminal = terminal.unwrap_or_else(|| terminal_name(rc_name, None));
        let mut claude_args = o.claude_args.clone();
        if o.chrome {
            claude_args.push("--chrome".into());
        }
        // A subtask goes no further than the session that gave it, whatever mode it was last in (resume_args).
        if let Some(sub) = &o.options.subtask {
            let mut kept = sub.claude_args();
            if let Some(at) = claude_args.iter().position(|a| a == "--permission-mode") {
                let last = claude_args.drain(at..(at + 2).min(claude_args.len()));
                // One that gives subtasks itself is the person's to let go further: it is opened again as they left it.
                if sub.commander {
                    kept.splice(..2, last);
                }
            }
            claude_args.extend(kept);
        }
        // Until `claude agents` lists it, nothing says that the folder of a conversation being opened again is in use.
        if let Some(at) = claude_args.iter().position(|a| a == "--resume")
            && let Some(id) = claude_args.get(at + 1)
        {
            self.l()
                .claude_tmp_opening
                .lock()
                .unwrap()
                .insert(id.clone(), Instant::now() + LAUNCH_TIMEOUT);
        }
        // Claude Code does not start with a folder it cannot use: it then uses its default one.
        let mut env = crate::managed::own_clean_env();
        // Its account (its CLAUDE_CONFIG_DIR, none for "home"): a switch of the default changes only the sessions
        // started from now on.
        let account = o
            .account
            .clone()
            .unwrap_or_else(|| self.accounts.default_id(crate::accounts::Agent::Claude));
        env.extend(self.accounts.prepare(crate::accounts::Agent::Claude, &account));
        match prepare_claude_tmp(&self.cfg.claude_tmp_dir, uid()) {
            Ok(()) => {
                env.insert(
                    "CLAUDE_CODE_TMPDIR".into(),
                    self.cfg.claude_tmp_dir.to_string_lossy().into_owned(),
                );
            }
            Err(e) => log!(
                "cannot use {} for Claude Code's temporary files; starting it with its default folder {e}",
                self.cfg.claude_tmp_dir.display()
            ),
        }
        let commands = self
            .l()
            .session_commands
            .get_or_init(|| async {
                let c = session_commands(&self.l().native_host).await;
                log!("status lines and hooks run on {}", c.status_line[0]);
                c
            })
            .await
            .clone();
        // Its status line reports the context window and the plan's usage limits to gasho-daemon. Work in a worktree
        // goes to a session of its own there, which Gasho shows.
        // A subtask of another agent's session runs none of the folder's commands (Subtask::claude_args).
        let user = user_status_line(Path::new(dir), &self.cfg.claude_dir)
            .filter(|_| !o.options.subtask.as_ref().is_some_and(|s| s.foreign));
        let mut more = Map::new();
        // A chat reads the files attached to it, which its hook alone holds it to: the person's `disableAllHooks` would
        // leave every file to Read.
        let reads = o.chat;
        // Work in a worktree goes to a session of its own there; Claude's questions are answered in Gasho.
        let mut hooks = if reads {
            more.insert("disableAllHooks".into(), Value::Bool(false));
            chat_read_hooks(&commands.chat_read, &self.cfg.attachments_dir)
        } else {
            guard_hooks(&commands.guard)
        };
        let hook_socket = self.hook_socket();
        hooks.extend(question_hooks(&commands.question, &hook_socket));
        hooks.extend(prompt_hooks(&commands.prompt, &hook_socket));
        more.insert("hooks".into(), Value::Object(hooks));
        // Fast mode is this session's own: it starts off, and Gasho turns it on for this session only (fast_setting.rs).
        more.insert("fastModePerSessionOptIn".into(), Value::Bool(true));
        // It would go on by itself once its usage limit is reset, beside the session that went on with its work
        // (daemon/orchestration/reroute.rs).
        if o.options.subtask.as_ref().is_some_and(|s| !s.commander) {
            more.insert("autoContinueAtUsageLimit".into(), Value::Bool(false));
        }
        // An account's session writes its memory in "home"'s folder itself: through its own, Claude Code asks each time.
        // A confined subtask goes on being asked, as the session that gave it could not write there.
        let confined = o.options.subtask.as_ref().is_some_and(|s| s.confined());
        if !confined && let Some(memory) = self.accounts.claude_memory_dir(&account, Path::new(dir), &env) {
            more.insert(crate::accounts::MEMORY_SETTING.into(), Value::String(memory));
        }
        let (status_args, status_env) = status_line_launch(
            &hook_socket,
            self.cfg.hook_secret.as_deref(),
            user.as_ref(),
            &commands.status_line,
            more,
        );
        env.extend(status_env);
        // One argument: a name starting with "-" (say "-wip") given on its own would be read as Claude Code's options.
        let mut args = vec![format!("--remote-control={rc_name}")];
        args.extend(claude_args.iter().cloned());
        args.extend(status_args);
        // Gasho's MCP server and the rule on its tools: the session keeps them. The screen tools are given as they are
        // now (unless it was started without them), and neither they nor the orchestration tools to a chat or a
        // Reaction's conversation; their key is made for this start, and bound to the session once its id is known.
        let reaction = if o.chat { None } else { self.reaction_rule(dir) };
        let mut tools = self.mcp_tools().asked(&o.options);
        if o.chat || reaction.is_some() {
            tools.browser = false;
            tools = tools.without_screen();
            tools.orchestration = false;
        }
        // Bound once started: a fork resumes another session's conversation under an id of its own.
        let keys: &dyn crate::session_args::ScreenKeys = &**self;
        let mcp = self.gasho_mcp().and_then(|m| m.for_start(tools, Some(keys), None));
        let screen_key = mcp.as_ref().and_then(|m| m.key()).map(String::from);
        if o.chat {
            // A chat has no tool to work in a worktree with, nor the Skill tool.
            args.extend(crate::chat::claude_chat_args(mcp.as_ref(), reads));
        } else if let Some(reaction) = reaction {
            // A Reaction's conversation (in its folder, also opened again or woken): told which automation it changes.
            args.extend(crate::session_args::reaction_args(
                self.l().plugin_dir.as_deref(),
                mcp.as_ref(),
                &reaction,
            ));
        } else {
            args.extend(agent_worktree_args(self.l().plugin_dir.as_deref(), mcp.as_ref()));
        }
        let pid = match self
            .l()
            .terminals
            .start(TerminalStart {
                name: terminal.clone(),
                cwd: dir.into(),
                file: self.cfg.claude_bin.clone(),
                args,
                env,
            })
            .await
        {
            Ok(pid) => pid,
            Err(e) => {
                log!("could not start a terminal for {} {e}", quoted(rc_name, &terminal));
                return Err("Claude Code を起動できませんでした（端末を用意できませんでした）。"
                    .to_string()
                    .into());
            }
        };
        self.l().own_pids.lock().unwrap().insert(pid);
        log!(
            "launching \"{}\" in {dir} (terminal {}){}{}",
            aside(rc_name),
            terminal_label(&terminal),
            if o.chat { " as a chat" } else { "" },
            if claude_args.is_empty() {
                String::new()
            } else {
                format!(" with {}", claude_args.join(" "))
            }
        );
        let mut started = self.claude_listed(&terminal, pid, dir, rc_name, &o).await?;
        started.reads_attachments = reads;
        if let Some(key) = &screen_key {
            self.bind_screen_key(key, &started.session_id);
        }
        if let Some(fork) = fork {
            fork.confirm().await;
        }
        Ok(started)
    }

    /// Answers what a Claude Code asks while it starts, until its file (or `claude agents`) has its session id.
    pub(crate) async fn claude_listed(
        self: &Arc<Self>,
        terminal: &str,
        pid: i64,
        dir: &str,
        rc_name: &str,
        o: &ClaudeStart,
    ) -> Result<ClaudeStarted, StartFailed> {
        let terminals = &self.l().terminals;
        let label = quoted(rc_name, terminal);
        let begun = Instant::now();
        let deadline = begun + LAUNCH_TIMEOUT;
        let mut mcp_declined = false;
        let mut resume_asked = false;
        let accept = |id: &str| o.accept.as_ref().is_none_or(|a| a(id));
        // Claude Code's file has the session id as soon as its list does (the list reads the file). The list, read on
        // the side, took 20 s and more on a busy machine, and printed nothing when it was stopped then.
        let listed: Arc<Mutex<Vec<AgentRow>>> = Arc::default();
        let listing = Arc::new(AtomicBool::new(false));
        let list_failed = Arc::new(AtomicBool::new(false));
        let mut list_started: Option<Instant> = None;
        // Claude Code's file can have the session id before its state, while a dialog may still be drawn: the screen
        // is then looked at every LAUNCH_STEP, as before, until it has its state too.
        let mut id_without_status = false;
        let fail = |e: &str| -> StartFailed { e.to_string().into() };
        while Instant::now() < deadline {
            let step = if id_without_status || begun.elapsed() >= LAUNCH_FAST_FOR {
                LAUNCH_STEP
            } else {
                LAUNCH_FAST_STEP
            };
            sleep(step).await;
            // The dialogs are drawn at the bottom, in place of the prompt box. A conversation being resumed can quote
            // their words above it, so only a dialog that has the keys counts.
            let screen = terminals.screen(terminal).await.map(|s| s.plain).unwrap_or_default();
            let question = trust_question(&screen);
            // Its "Yes, …" trusts more than the folder asked about.
            let home = if question.is_none() {
                home_trust_question(&screen)
            } else {
                None
            };
            if question.is_some()
                || home.is_some()
                || (dialog_open(&screen) && at_bottom(&screen, trust_prompt_re(), 15))
            {
                let untrusted = |warnings| StartFailed {
                    error: "このフォルダーは、まだ Claude Code に信頼されていません。".into(),
                    needs_trust: Some(warnings),
                    fork: false,
                };
                if o.trust == Trust::No {
                    terminals.kill(terminal).await;
                    return Err(untrusted(question.or(home).map(|q| q.warnings).unwrap_or_default()));
                }
                if home.is_some() {
                    terminals.kill(terminal).await;
                    log!("{label}: did not trust {dir}, as Claude Code asked to trust the home folder with it");
                    return Err(fail(
                        "Claude Code が、このリポジトリと一緒にホームのフォルダーも信頼するかを尋ねました。頼まれたフォルダーより広く信頼することになるので、答えずに終わりました。端末で一度 claude を起動し、自分で答えてから、もう一度試してください。",
                    ));
                }
                let said = question.as_ref().and_then(|q| q.said.as_ref());
                let asked_with = match &o.trust {
                    Trust::Shown(shown) => said == Some(shown),
                    trust => matches!(trust, Trust::Yes | Trust::Unseen),
                };
                if !asked_with {
                    terminals.kill(terminal).await;
                    log!(
                        "{label}: did not trust {dir}: the person is yet to be asked with what Claude Code says of it"
                    );
                    return Err(match said {
                        Some(said) => untrusted(said.clone()),
                        None => fail(
                            "このフォルダーは、まだ Claude Code に信頼されていません。Claude Code の確認の文をすべては読み取れなかったので、Gasho の画面では確かめられません。端末で一度 claude を起動し、自分で答えてから、もう一度試してください。",
                        ),
                    });
                }
                if question.is_none() || self.answer_trust(terminal).await.is_err() {
                    terminals.kill(terminal).await;
                    return Err(fail(
                        "Claude Code の「このフォルダーを信頼するか」の確認に答えられませんでした。端末で一度 claude を起動して信頼してから、もう一度試してください。",
                    ));
                }
                log!("{label}: trusted {dir} in Claude Code, as asked from Gasho");
                continue;
            }
            if mcp_question_open(&screen) {
                if self
                    .close_with(terminal, "Esc", |s| !mcp_question_open(s))
                    .await
                    .is_err()
                {
                    terminals.kill(terminal).await;
                    return Err(fail(
                        "Claude Code が、このフォルダーの MCP サーバーを使うかを尋ねたまま、答えを受け付けませんでした。",
                    ));
                }
                mcp_declined = true;
                log!("{label}: started without the new MCP servers of {dir}");
                continue;
            }
            if o.chrome && chrome_onboarding_open(&screen) {
                if self
                    .close_with(terminal, "Enter", |s| !chrome_onboarding_open(s))
                    .await
                    .is_err()
                {
                    terminals.kill(terminal).await;
                    return Err(fail(
                        "Claude Code が Claude in Chrome の説明を出したまま、Enter を受け付けませんでした。",
                    ));
                }
                log!("{label}: closed the explanation of Claude in Chrome");
                continue;
            }
            if o.resuming && resume_question_shown(&screen) {
                match self.answer_resume_question(terminal).await {
                    Ok(true) => {
                        resume_asked = true;
                        continue;
                    }
                    Ok(false) => {}
                    Err(_) => {
                        terminals.kill(terminal).await;
                        return Err(fail(
                            "Claude Code が会話の再開のしかたを尋ねたまま、答えを受け付けませんでした。",
                        ));
                    }
                }
            }
            let reg = read_registry(&self.cfg.claude_dir, Int(pid)).await;
            // Its state is written once its prompt box is up.
            let has_status = reg
                .as_ref()
                .and_then(|r| r.status.as_deref())
                .is_some_and(|s| !s.is_empty());
            let from_file = reg.and_then(|r| r.session_id).filter(|s| !s.is_empty() && accept(s));
            id_without_status = from_file.is_some() && !has_status;
            let in_file = from_file.is_some();
            let id = match from_file {
                // Without its state, the id is taken only after a whole LAUNCH_STEP, as it was before.
                Some(id) => (has_status || step == LAUNCH_STEP).then_some(id),
                None => listed
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|r| r.pid == Some(Int(pid)) && r.session_id.as_deref().is_some_and(|s| !s.is_empty()))
                    .and_then(|r| r.session_id.clone())
                    .filter(|s| accept(s)),
            };
            if let Some(session_id) = id {
                return Ok(ClaudeStarted {
                    session_id,
                    terminal: terminal.into(),
                    pid,
                    resume_asked,
                    mcp_declined,
                    reads_attachments: false,
                });
            }
            if !is_alive(pid) {
                break;
            }
            // The list only while the file has no id, and not as often as the screen is looked at.
            if !in_file
                && begun.elapsed() >= LAUNCH_LIST_AFTER
                && list_started.is_none_or(|t| t.elapsed() >= LAUNCH_STEP)
                && !listing.swap(true, Ordering::SeqCst)
            {
                list_started = Some(Instant::now());
                let (bin, listed, listing, list_failed) = (
                    self.cfg.claude_bin.clone(),
                    listed.clone(),
                    listing.clone(),
                    list_failed.clone(),
                );
                let env = self.claude_list_env(o.account.as_deref());
                let label = label.clone();
                tokio::spawn(async move {
                    match list_agents(&bin, &env).await {
                        Ok(rows) => *listed.lock().unwrap() = rows,
                        Err(e) => {
                            if !list_failed.swap(true, Ordering::SeqCst) {
                                log!(
                                    "{label}: could not read Claude Code's list of sessions, reading its file only {e}"
                                );
                            }
                        }
                    }
                    listing.store(false, Ordering::SeqCst);
                });
            }
        }
        if let Ok(last) = terminals.screen(terminal).await {
            log!(
                "{label} did not start; the end of its screen:\n{}",
                aside(bottom_lines(&last.plain, 8).join("\n"))
            );
        }
        terminals.kill(terminal).await;
        Err(fail(
            "Claude Code を起動できませんでした（時間内にセッションを確認できませんでした）。",
        ))
    }

    /// Waits until the screen satisfies `done` (polling every `step`, up to `ms`).
    pub(crate) async fn wait_screen(
        &self,
        terminal: &str,
        done: impl Fn(&Screen) -> bool,
        ms: Duration,
        step: Duration,
    ) -> Option<Screen> {
        let mut waited = Duration::ZERO;
        while waited < ms {
            sleep(step).await;
            waited += step;
            if let Ok(s) = self.l().terminals.screen(terminal).await
                && done(&s)
            {
                return Some(s);
            }
        }
        None
    }

    /// Answers Claude Code's question whether to trust the folder with "Yes, I trust this folder" (and its repository,
    /// for a folder in a git repository) or "Yes, I trust this repository" (from 2.1.358): the cursor is moved there one
    /// key at a time, reading the screen after each, and Enter is pressed only once it is there, and only once. Fails
    /// when the question does not take the answer.
    async fn answer_trust(&self, terminal: &str) -> Result<(), String> {
        let t = &self.l().terminals;
        let step = Duration::from_millis(200);
        for _ in 0..6 {
            let q =
                trust_question(&t.screen(terminal).await?.plain).ok_or("the trust question is not on the screen")?;
            if q.on_yes {
                t.keys(terminal, &["Enter"]).await?;
                if self
                    .wait_screen(
                        terminal,
                        |s| trust_question(&s.plain).is_none(),
                        Duration::from_secs(5),
                        step,
                    )
                    .await
                    .is_some()
                {
                    return Ok(());
                }
                return Err("the trust question did not close".into());
            }
            t.keys(terminal, &[if q.yes_below { "Down" } else { "Up" }]).await?;
            self.wait_screen(
                terminal,
                |s| trust_question(&s.plain).is_some_and(|q| q.on_yes),
                Duration::from_millis(1500),
                step,
            )
            .await;
        }
        Err("the cursor did not reach \"Yes, I trust this …\"".into())
    }

    /// Answers Claude Code's question about resuming an old, long conversation so that the conversation goes on as it
    /// was. Asked as it is resumed, Esc does that ("Esc to resume"). Asked of a running session that has sat idle, the
    /// answer is "Resume", with Enter: the cursor is moved there first, reading the screen after each key, and Enter is
    /// pressed only with the cursor seen on it, as on "Start a new conversation" it would start a new conversation.
    /// Ok(false) when no question it can answer is open; fails when the question does not take the answer.
    pub(crate) async fn answer_resume_question(&self, terminal: &str) -> Result<bool, String> {
        let t = &self.l().terminals;
        let step = Duration::from_millis(200);
        for _ in 0..4 {
            let screen = t.screen(terminal).await?.plain;
            if resume_question_open(&screen) {
                self.close_with(terminal, "Esc", |s| !resume_question_open(s)).await?;
                return Ok(true);
            }
            let Some(q) = idle_resume_question(&screen) else {
                return Ok(false);
            };
            if q.on_resume {
                t.keys(terminal, &["Enter"]).await?;
                return match self
                    .wait_screen(
                        terminal,
                        |s| !resume_question_shown(&s.plain),
                        Duration::from_secs(5),
                        step,
                    )
                    .await
                {
                    Some(_) => Ok(true),
                    None => Err("the question about resuming did not close".into()),
                };
            }
            t.keys(terminal, &["Up"]).await?;
            self.wait_screen(
                terminal,
                |s| idle_resume_question(&s.plain).is_none_or(|q| q.on_resume),
                Duration::from_millis(1500),
                step,
            )
            .await;
        }
        Err("the cursor did not reach \"Resume\"".into())
    }

    /// `key` to what Claude Code shows while it starts (the question about a folder's new MCP servers: Esc; the
    /// explanation of Claude in Chrome: Enter) until `closed`.
    pub(crate) async fn close_with(
        &self,
        terminal: &str,
        key: &str,
        closed: impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        for _ in 0..3 {
            self.l().terminals.keys(terminal, &[key]).await?;
            if self
                .wait_screen(
                    terminal,
                    |s| closed(&s.plain),
                    Duration::from_secs(3),
                    Duration::from_millis(200),
                )
                .await
                .is_some()
            {
                return Ok(());
            }
        }
        Err(format!("{key} did not close what Claude Code showed"))
    }

    // ---- typing into a session ----

    /// Takes an input waiting off a session's queue (session.cancelInput), unless it is being typed or was typed
    /// already: Claude Code may have it.
    pub async fn cancel_input(self: &Arc<Self>, session_id: &str, input_id: &str) -> CommandResult {
        // Codex's and Antigravity's take it off their own queues: until it is being sent.
        if self.codex.has(session_id) || self.acp_has(session_id) {
            let taken = match self.acp_of(session_id) {
                Some(acp) => acp.cancel_input(session_id, input_id).await,
                None => self.codex.cancel_input(session_id, input_id).await,
            };
            if !taken {
                return error("この指示は、もう送ったため取り消せません。");
            }
            log!("cancelled an input waiting for {session_id}");
            return result(true);
        }
        let id = self.managed().find(session_id).map(|m| m.session_id.clone());
        let Some(id) = id else {
            return error("このセッションは Gasho から起動したものではないため、指示を取り消せません。");
        };
        let taken = self
            .managed()
            .drop_where(&id, |i| i.id.as_deref() == Some(input_id) && !i.auto);
        if taken == 0 {
            return error("この指示は、もう Claude Code に打ち込んだため取り消せません。");
        }
        log!("cancelled an input waiting for {id}");
        self.save_managed().await;
        self.emit_sessions();
        result(true)
    }

    /// Types an input into a session started from Gasho (session.input), with the model, the effort level, ultracode
    /// and fast mode to switch to first (for this session only). A text, with files or not, may be typed while Claude
    /// works.
    pub async fn input(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        text: &str,
        switches: Switches,
        files: Vec<InputFile>,
    ) -> CommandResult {
        self.input_from(request_id, session_id, text, switches, files, InputFrom::Screen)
            .await
    }

    /// `input`, saying where the input came from: a command for the shell is taken from Gasho's screen alone (for Claude
    /// Code, also at the time picked there).
    pub async fn input_from(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        text: &str,
        switches: Switches,
        files: Vec<InputFile>,
        from: InputFrom,
    ) -> CommandResult {
        // It would work beside the one that went on with its work, in the same folder: only the person has it do so.
        if from != InputFrom::Screen && self.handed_to(session_id).is_some() {
            return error(HANDED_ON);
        }
        let mut switches = switches;
        let mut left = Left::new();
        if switches.goal
            && let Some(why) = no_goal(crate::js::trim(text))
        {
            switches.goal = false;
            left.push((SwitchField::Goal, why.into()));
        }
        if switches.orchestration == Some(true)
            && let Some(why) = self.orchestration_refused(session_id)
        {
            switches.orchestration = None;
            left.push((SwitchField::Orchestration, not_given(why)));
        }
        let r = self
            .send_input(request_id, session_id, text, switches, files, from)
            .await;
        if r.ok { without(r, left) } else { r }
    }

    async fn send_input(
        self: &Arc<Self>,
        request_id: &str,
        session_id: &str,
        text: &str,
        switches: Switches,
        files: Vec<InputFile>,
        from: InputFrom,
    ) -> CommandResult {
        if self.codex.has(session_id) {
            return self
                .input_to_codex(request_id, session_id, text, &switches, &files, from)
                .await;
        }
        if self.acp_has(session_id) {
            return self
                .input_to_antigravity(request_id, session_id, text, &switches, &files, from)
                .await;
        }
        // By the session's id from here on: `session_id` can be one the session had before /clear, and /clear can give
        // it a new id while the files are written.
        let Some((id, terminal, hibernated, chat, reads, hooked, gassho_mode)) =
            self.managed().find(session_id).map(|m| {
                (
                    m.session_id.clone(),
                    m.terminal.clone(),
                    m.hibernated.is_some(),
                    m.is_chat(),
                    m.reads_attachments,
                    m.prompt_hook,
                    m.gassho_mode,
                )
            })
        else {
            return error(
                "このセッションには Gasho から入力できません。入力できるのは、Gasho が起動したセッションだけです。",
            );
        };
        if switches.agent_model.is_some() || switches.agent_effort.is_some() {
            return error("Claude Code のセッションでは、Codex のモデルと Effort を選べません。");
        }
        let body = text.trim();
        if body.is_empty() && files.is_empty() {
            return error("入力が空です。");
        }
        if js_len(body) > MAX_INPUT {
            return error(TOO_LONG);
        }
        // A chat has no shell (4rtofl/Gasho.Epic#208), an automation's text is for the agent (4rtofl/Gasho.Epic#1424),
        // and a model in another session may have sent what the control socket was sent (4rtofl/Gasho.Daemon#622): a
        // text that starts with "!" goes to the model as a message.
        let as_message = matches!(from, InputFrom::Automation | InputFrom::Control);
        let message_only = chat || as_message;
        let shell = (!message_only)
            .then(|| shell_input_problem(body, files.len()))
            .flatten();
        if let Some(refused) = refused_command(body).or(shell.map(String::from)) {
            return error(refused);
        }
        // A hibernated chat starts again with Read, as a chat started now does.
        let reads = hibernated || reads;
        if chat && !files.is_empty() && !reads {
            return error(crate::chat::CANNOT_READ_FILES);
        }
        let body = if switches.goal {
            format!("/goal {body}")
        } else if message_only {
            crate::chat::claude_chat_text(body)
        } else {
            body.to_string()
        };
        let body = body.as_str();
        let mut message = body.to_string();
        if !files.is_empty() {
            // Claude Code reads the files mentioned as @path when the message is sent while Claude does not work.
            // Typed while it works, the message reaches Claude as it was typed, @path and all, and Claude opens the
            // files itself (#96).
            let paths = match self.save_attachments(&id, &files) {
                Ok(p) => p,
                Err(e) => return error(e),
            };
            let mentions: Vec<String> = paths.iter().map(|p| format!("@{}", p.display())).collect();
            message = [body.to_string(), mentions.join("\n")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            // With the cursor right after an @path, Claude Code offers to complete it, and Enter takes the offer instead
            // of sending the message. A space after the path closes the offer; Claude Code records the message without
            // it.
            message.push(' ');
        }
        let orchestration = switches
            .orchestration
            .is_some_and(|on| self.switch_orchestration(&id, on));
        // A text, with files or not, may be typed while Claude works; a switch or a command waits for the turn to end.
        let plain = switches.fields().is_empty() && !orchestration && !message.starts_with(['/', '!']);
        self.managed().enqueue(
            &id,
            QueuedInput {
                id: Some(request_id.into()),
                text: message,
                model: switches.model.as_ref().and_then(word),
                effort: switches.effort.as_ref().and_then(word),
                ultracode: switches.ultracode,
                fast: switches.fast,
                simplify: switches.simplify,
                gassho_mode: switches.gassho_mode,
                plan: switches.plan,
                orchestration,
                while_busy: plain,
                as_message,
                ..QueuedInput::default()
            },
        );
        // Saved before it is typed, which can wait long: gasho-daemon may be restarted meanwhile.
        self.save_managed().await;
        let expired = self.expired_warning(&id);
        // One that comes back is started with the hook.
        let hookless = !hibernated && !hooked;
        let untold = (switches.simplify == Some(true) && hookless).then(|| NOT_TOLD.to_string());
        // The screen says the mode with every input: told of only as it is turned on.
        let gassho_untold =
            (switches.gassho_mode == Some(true) && !gassho_mode && hookless).then(|| GASSHO_NOT_TOLD.to_string());
        if hibernated {
            // Typed once it is back; the screen shows that it is coming back.
            drop(self.wake(&id));
            self.emit_sessions();
            return CommandResult {
                queued: Some(true),
                warning: expired,
                ..result(true)
            };
        }
        let mut outcome = None;
        let mut failed = None;
        // The queue may have held earlier inputs: what happened to those is not this request's to report.
        match self.flush_input(&id).await {
            Ok(Some(o)) if o.id.as_deref() == Some(request_id) => outcome = Some(o),
            Ok(_) => {}
            Err(e) => {
                // The input is back on the queue and is sent later: saying that it failed would invite sending it
                // again.
                log!("could not send the input to {id} yet {e}", e = aside(&e));
                failed =
                    Some("Claude Code の画面を操作できませんでした。入力は待たせてあり、あとで送ります。".to_string());
            }
        }
        let now = self
            .managed()
            .by_terminal(&terminal)
            .map(|m| m.session_id.clone())
            .unwrap_or(id);
        let queued = self
            .managed()
            .waiting(&now)
            .iter()
            .any(|i| i.id.as_deref() == Some(request_id));
        self.emit_sessions();
        let (mut warnings, switched) = outcome.map(|o| (o.warnings, o.unapplied)).unwrap_or_default();
        warnings.extend(failed);
        warnings.extend(expired);
        warnings.extend(untold);
        warnings.extend(gassho_untold);
        // Each once, in the order first met.
        let mut unapplied: Vec<SwitchField> = Vec::new();
        for f in switched {
            if !unapplied.contains(&f) {
                unapplied.push(f);
            }
        }
        CommandResult {
            queued: Some(queued),
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
            unapplied: (!unapplied.is_empty()).then_some(unapplied),
            ..result(true)
        }
    }

    /// Switches the orchestration tools that the session has, at once: only what their calls answer changes, also while
    /// it works. One without them that sleeps wakes with them; else, whether it is to be given them before the input is
    /// typed.
    fn switch_orchestration(&self, id: &str, on: bool) -> bool {
        let mut mg = self.managed();
        let Some(m) = mg.get_mut(id) else { return false };
        if m.orchestration {
            m.switched.set(on);
        } else if !on {
            mg.ask_no_orchestration(id);
        } else if m.hibernated.is_some() && !self.is_waking(id) {
            m.give_orchestration();
        } else {
            return true;
        }
        false
    }

    /// What Claude is told with a message that reaches it (Received::Prompt): the hook's answer, once with what the
    /// person switched the orchestration tools to, and while they want simpler replies or are in the Gassho mode.
    pub(crate) fn told_with_prompt(self: &Arc<Self>, payload: &Value) -> Option<Value> {
        let text = |key| payload.get(key).and_then(Value::as_str);
        let mut told = Vec::new();
        {
            let mut mg = self.managed();
            let id = mg.find(text("session_id")?)?.session_id.clone();
            let m = mg.get_mut(&id)?;
            // Not with the /plan that Gasho types before the message: it does not reach Claude.
            if text("prompt").is_none_or(|p| p.trim() != "/plan")
                && let Some(due) = m.switched.due()
            {
                m.switched.tell = None;
                told.push(due.text());
            }
            if !told.is_empty() {
                let d = self.clone();
                tokio::spawn(async move { d.save_managed().await });
            }
            if m.simplify {
                told.push(crate::g2::simplify::TOLD.to_string());
            }
            if m.gassho_mode {
                told.push(crate::gassho_mode::ON_RULE.to_string());
            }
        }
        (!told.is_empty()).then(|| {
            json!({
                "hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit",
                    "additionalContext": told.join("\n\n"),
                }
            })
        })
    }

    /// What the screen is told, once, of the inputs dropped as too old when gasho-daemon started (see
    /// `QueuedInput::saved_at`).
    fn expired_warning(&self, session_id: &str) -> Option<String> {
        let dropped = self.managed().take_expired(session_id);
        let first = dropped.first()?;
        let head: String = first.text.trim().chars().take(40).collect();
        let more = if first.text.trim().chars().count() > 40 {
            "…"
        } else {
            ""
        };
        Some(format!(
            "保存してから 24 時間を過ぎた入力 {} 件（「{head}{more}」など）は、送らずに捨てました。必要なら送り直してください。",
            dropped.len()
        ))
    }

    /// Saves files sent with an input into the session's attachment folder; returns their paths.
    pub(crate) fn save_attachments(&self, session_id: &str, files: &[InputFile]) -> Result<Vec<PathBuf>, String> {
        use gasho_os::fs::OpenPrivate;
        use std::io::Write;
        let dir = self.attachments_of(session_id);
        gasho_os::fs::create_private_dir_all(&dir).map_err(|e| e.to_string())?;
        // 20261112T130512
        let iso = crate::util::iso_time(now_ms()).replace(['-', ':'], "");
        let stamp: String = iso.chars().take(15).collect();
        let engine = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::GeneralPurposeConfig::new()
                .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
                .with_decode_allow_trailing_bits(true),
        );
        let mut paths = Vec::new();
        for (i, f) in files.iter().enumerate() {
            let file = dir.join(format!("{stamp}-{}-{}", i + 1, safe_file_name(&f.name)));
            let clean: String = f.data.chars().filter(|c| !c.is_whitespace()).collect();
            let data = engine.decode(clean).map_err(|e| e.to_string())?;
            let mut out = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .private()
                .open(&file)
                .map_err(|e| e.to_string())?;
            out.write_all(&data).map_err(|e| e.to_string())?;
            paths.push(file);
        }
        Ok(paths)
    }

    /// The session's status right now (not the last poll), so input is typed only while it is idle: from its file
    /// while its Claude Code runs, else from the list.
    pub(crate) async fn current_status(&self, pid: i64) -> Option<SessionStatus> {
        let reg = if is_alive(pid) {
            read_registry(&self.cfg.claude_dir, Int(pid)).await
        } else {
            None
        };
        if reg
            .as_ref()
            .and_then(|r| r.status.as_deref())
            .is_some_and(|s| !s.is_empty())
        {
            return Some(session_status(None, reg.as_ref()));
        }
        let rows = self.list_claude(None).await.ok()?;
        let row = rows.into_iter().find(|r| r.pid == Some(Int(pid)))?;
        Some(session_status(
            Some(&row),
            read_registry(&self.cfg.claude_dir, Int(pid)).await.as_ref(),
        ))
    }

    /// Types the waiting inputs of the sessions started from Gasho, those that can take them now.
    pub fn flush_waiting_inputs(self: &Arc<Self>) {
        let ids: Vec<(String, String)> = self
            .managed()
            .all()
            .filter(|m| m.hibernated.is_none())
            .map(|m| (m.session_id.clone(), m.name.clone()))
            .collect();
        for (id, name) in ids {
            if self.managed().pending(&id) == 0 || self.l().asleep.reopening.lock().unwrap().contains(&id) {
                continue;
            }
            // A failure leaves the input on the queue for the next try.
            let d = self.clone();
            tokio::spawn(async move {
                if let Err(e) = d.flush_input(&id).await {
                    log!(
                        "could not send the waiting input to {} {e}",
                        by_name(&name, &id),
                        e = aside(&e)
                    );
                }
            });
        }
    }

    /// Types the next waiting input if the session is idle and no dialog is open. One message per idle period. Returns
    /// what happened (None when nothing was tried). Fails when a /model picker cannot be closed, or the terminal cannot
    /// be used; the input is then back on the queue. A session without the orchestration tools that the input asks for
    /// is given them first.
    pub async fn flush_input(self: &Arc<Self>, session_id: &str) -> Result<Option<InputOutcome>, String> {
        let r = self.flush_next(session_id).await;
        if !matches!(&r, Ok(Some(o)) if o.asks_for_tools) {
            return r;
        }
        let reopening = &self.l().asleep.reopening;
        if !reopening.lock().unwrap().insert(session_id.to_string()) {
            return Ok(None);
        }
        let given = self.give_orchestration(session_id).await;
        reopening.lock().unwrap().remove(session_id);
        // In the terminal it runs in now, if it runs.
        let typed = self.flush_next(session_id).await?;
        let Err(why) = given else { return Ok(typed) };
        let mut out = typed.or(r?).unwrap_or_default();
        out.asks_for_tools = false;
        out.unapplied.push(SwitchField::Orchestration);
        out.warnings.push(not_given(&why));
        Ok(Some(out))
    }

    async fn flush_next(self: &Arc<Self>, session_id: &str) -> Result<Option<InputOutcome>, String> {
        let Some(terminal) = self.managed().get(session_id).map(|m| m.terminal.clone()) else {
            return Ok(None);
        };
        if !self.l().flushing.lock().unwrap().insert(terminal.clone()) {
            return Ok(None);
        }
        let r = self.flush_in(&terminal).await;
        self.l().flushing.lock().unwrap().remove(&terminal);
        let typed = {
            let mut m = self.managed();
            match m.by_terminal(&terminal).map(|s| s.session_id.clone()) {
                Some(id) => m.typed(&id),
                None => false,
            }
        };
        if typed {
            self.save_managed().await;
        }
        r
    }

    /// The session in `terminal` now: its id (which /clear changes), PID and name as the log has it.
    fn session_in(&self, terminal: &str) -> Option<(String, i64, String, bool)> {
        self.managed().by_terminal(terminal).map(|m| {
            let label = by_name(&m.name, &m.session_id);
            (m.session_id.clone(), m.pid.0, label, m.hibernated.is_some())
        })
    }

    async fn flush_in(self: &Arc<Self>, terminal: &str) -> Result<Option<InputOutcome>, String> {
        let Some((id, pid, name, hibernated)) = self.session_in(terminal) else {
            return Ok(None);
        };
        let pending = self.managed().pending(&id);
        // A session shown waiting on the question about resuming: shown so no longer once the question is gone (answered
        // in the terminal) or nothing waits for it, even while the next try waits.
        if self.l().resume_blocked.lock().unwrap().contains(terminal) {
            let gone = hibernated
                || pending == 0
                || !self
                    .l()
                    .terminals
                    .screen(terminal)
                    .await
                    .is_ok_and(|s| resume_question_shown(&s.plain));
            if gone {
                self.unblock_resume(terminal);
                self.l().settle_until.lock().unwrap().remove(&id);
            }
        }
        if hibernated || pending == 0 {
            return Ok(None);
        }
        let until = self.l().settle_until.lock().unwrap().get(&id).copied();
        if let Some(until) = until {
            let now = Instant::now();
            if until > now {
                self.schedule_refresh(until - now + Duration::from_millis(100));
                return Ok(None);
            }
            self.l().settle_until.lock().unwrap().remove(&id);
        }
        let terminals = &self.l().terminals;
        let mut status = self.current_status(pid).await;
        if status == Some(SessionStatus::Busy) {
            self.saw_work(&id);
        }
        // A panel that a slash command typed from Gasho opened after flush_item stopped waiting for it. Once Claude has
        // worked since the command (a skill, /review, a text that starts with "/"), a dialog is no command's panel but
        // one that Claude Code opens as Claude works, such as an MCP server's question, where Esc would decline.
        let typed_at = self.l().command_typed.lock().unwrap().get(terminal).copied();
        let worked_at = self.l().worked_at.lock().unwrap().get(&id).copied();
        let lately = typed_at.is_some_and(|at| at.elapsed() < COMMAND_PANEL_LATE && worked_at.is_none_or(|w| w < at));
        if status == Some(SessionStatus::Waiting) && lately {
            match self.close_command_panel(terminal, pid).await {
                Some(true) => {
                    log!("{name}: closed the panel that a command typed from Gasho opened late");
                    self.l().command_typed.lock().unwrap().remove(terminal);
                    status = self.current_status(pid).await;
                }
                Some(false) => log!("{name}: could not close the panel that a command typed from Gasho opened"),
                None => {}
            }
        }
        // Claude Code's question about resuming an old, long conversation has the keys, and the session waits on it:
        // Claude Code asks it on its own of a session that has sat idle since its prompt cache expired, and a session
        // being resumed can still be asking once it has its id. Its file then says that a dialog of its own is open, or
        // still says idle (its file is not read as proof of either); a permission request says otherwise, and Esc would
        // refuse it.
        let mut resumed = false;
        let may_ask = match status {
            Some(SessionStatus::Idle) => true,
            Some(SessionStatus::Waiting) => read_registry(&self.cfg.claude_dir, Int(pid))
                .await
                .is_some_and(|r| r.waiting_for.as_deref() == Some(DIALOG_OPEN)),
            _ => false,
        };
        if may_ask
            && terminals
                .screen(terminal)
                .await
                .is_ok_and(|s| resume_question_shown(&s.plain))
        {
            match self.answer_resume_question(terminal).await {
                Ok(true) => {
                    log!(
                        "{name}: answered Claude Code's question about resuming the conversation, to type the waiting input"
                    );
                    resumed = true;
                    self.unblock_resume(terminal);
                    // Claude Code writes its file once it has drawn the prompt box again.
                    for _ in 0..10 {
                        status = self.current_status(pid).await;
                        if status != Some(SessionStatus::Waiting) {
                            break;
                        }
                        sleep(Duration::from_millis(100)).await;
                    }
                }
                answered => {
                    match answered {
                        Err(e) => log!(
                            "{name}: could not answer Claude Code's question about resuming {e}",
                            e = aside(&e)
                        ),
                        _ => log!("{name}: Claude Code asks about resuming in a form gasho-daemon does not answer"),
                    }
                    // Tried again later, not at every look: each try presses keys.
                    self.l()
                        .settle_until
                        .lock()
                        .unwrap()
                        .insert(id.clone(), Instant::now() + AUTO_RETRY);
                    self.schedule_refresh(AUTO_RETRY + Duration::from_millis(100));
                    // Shown in Gasho as what the session waits for, also when the input was queued earlier (Gasho
                    // hears the warning below only from an input typed right away).
                    if self.l().resume_blocked.lock().unwrap().insert(terminal.to_string()) {
                        self.emit_sessions();
                    }
                    let waiting = self.managed().waiting(&id).first().and_then(|i| i.id.clone());
                    return Ok(Some(InputOutcome {
                        id: waiting,
                        warnings: vec![RESUME_UNANSWERED.into()],
                        ..InputOutcome::default()
                    }));
                }
            }
        }
        let busy = status == Some(SessionStatus::Busy);
        let mut held = None;
        if status != Some(SessionStatus::Idle) {
            // Busy after an Enter that came back "unsure", pressed while the session was idle: Claude Code took it.
            if let Some(head) = self.managed().peek_mut(&id)
                && head.entered
                && !head.entered_while_busy
            {
                head.seen_busy = true;
            }
            // Claude Code's list of background tasks left open is closed first, busy or not: nothing can be typed while
            // it is open, and Claude Code holds back what it would tell Claude until it is closed, so a session waiting
            // for its subagents stays busy.
            if let Ok(s) = terminals.screen(terminal).await
                && tasks_dialog_open(&s.plain)
            {
                log!("{name}: closing Claude Code's list of background tasks, left open, before typing");
                self.close_tasks(terminal).await;
                self.schedule_refresh(Duration::from_millis(500));
                return Ok(None);
            }
            if !busy || self.managed().next_at(&id, true).is_none() {
                return Ok(None);
            }
            // A permission dialog that opens as Enter is pressed takes it as a yes: nothing is typed while one may
            // still open, and the next tool call waits until the text is in.
            held = self.hold_tools(&id);
            if held.is_none() {
                return Ok(None);
            }
        }
        let mut r = self.flush_item(terminal, &id, &name, busy, held).await;
        if resumed && let Ok(Some(o)) = &mut r {
            o.warnings.insert(0, RESUMED_FOR_INPUT.into());
        }
        if let Some(h) = held {
            let waited = self.release_tools(&id, h);
            if waited > 0 {
                log!("{name}: {waited} tool call(s) waited while a message was typed");
            }
        }
        r
    }

    /// The session in `terminal` is no longer shown waiting on the question about resuming (see flush_in).
    fn unblock_resume(&self, terminal: &str) {
        if self.l().resume_blocked.lock().unwrap().remove(terminal) {
            self.emit_sessions();
        }
    }

    /// The rest of flush_in, once the session can take an input: while Claude works (`busy`), with its tool calls
    /// `held`.
    async fn flush_item(
        self: &Arc<Self>,
        terminal: &str,
        id: &str,
        name: &str,
        busy: bool,
        held: Option<HeldTools>,
    ) -> Result<Option<InputOutcome>, String> {
        let screen = self.l().terminals.screen(terminal).await?.plain;
        // A /model picker (or its question) still open, e.g. from an Enter that Claude Code took late: close it first
        // (Esc changes nothing there). Any other dialog, such as a permission request, is the person's to answer. While
        // Claude works, Esc would stop it.
        if !model_picker_options(&screen).is_empty() || switch_question(&screen).is_some() {
            if busy {
                return Ok(None);
            }
            self.close_picker(terminal).await?;
        } else if tasks_dialog_open(&screen) {
            log!("{name}: closing Claude Code's list of background tasks, left open, before typing");
            self.close_tasks(terminal).await;
        } else if dialog_open(&screen) || (busy && notice_key(&screen) == Some("Esc")) {
            return Ok(None);
        }
        if !busy {
            let mg = self.managed();
            if let Some(next) = mg.waiting(id).first().filter(|i| i.orchestration)
                && mg.get(id).is_some_and(|m| !m.orchestration)
            {
                return Ok(Some(InputOutcome {
                    id: next.id.clone(),
                    asks_for_tools: true,
                    ..InputOutcome::default()
                }));
            }
        }
        let Some(mut item) = self.managed().next(id, busy) else {
            return Ok(None);
        };
        if item.auto {
            // Counted as sent from here on: while it is typed, it is on no queue, and a read of the transcript meanwhile
            // must not ask for the name once more (see name_after_title). Put back on the queue, it waits there.
            self.busy.title_sent.lock().unwrap().insert(id.to_string());
        }
        let mut out = InputOutcome {
            id: item.id.clone(),
            ..InputOutcome::default()
        };
        let later = |ms: Duration, why: &str| {
            self.l()
                .settle_until
                .lock()
                .unwrap()
                .insert(id.to_string(), Instant::now() + ms);
            self.schedule_refresh(ms + Duration::from_millis(100));
            log!("{name}: {why}");
        };
        if item.recheck {
            if self.typed_before_restart(id, &item).await {
                log!("{name}: the input kept over the restart had been typed already");
                self.emit_sessions();
                return Ok(Some(out));
            }
            // Not in the transcript: whatever an earlier try did to the prompt box, it is typed from the start.
            item.recheck = false;
            item.typing_at = None;
            item.entered = false;
            item.entered_at = None;
            item.seen_busy = false;
            item.entered_while_busy = false;
            self.managed().typing_as(id, &item);
        }
        if !item.auto && !item.entered {
            // Saved first: after a restart, only an input marked so can have been typed.
            item.typing_at = Some(Int(now_ms()));
            self.managed().typing_as(id, &item);
            self.save_managed().await;
        }
        if item.entered {
            // Taken since the Enter: by its transcript when it is followed (the box can hold the text again after a
            // stop), or else by the session having been busy.
            let followed = self.follows_transcript(id).await;
            if followed {
                self.read_tails_now().await;
            }
            let taken = if followed {
                self.prompt_taken(id, &item.text, item.entered_at.map_or(0, |a| a.0))
            } else {
                item.seen_busy
            };
            if taken {
                log!("{name}: the input whose Enter was late has been taken");
                self.emit_sessions();
                return Ok(Some(out));
            }
        }
        let entered_at = now_ms();
        let typed: Result<TypeResult, SwitchError> = async {
            if !item.entered {
                let needed = self.switches_needed(id, &item);
                if let Some(on) = item.simplify
                    && let Some(m) = self.managed().get_mut(id)
                {
                    m.simplify = on;
                }
                if let Some(on) = item.gassho_mode
                    && let Some(m) = self.managed().get_mut(id)
                {
                    m.gassho_mode = on;
                }
                if needed.model.is_some() || needed.effort.is_some() {
                    self.switch_model(terminal, id, needed.model.clone(), needed.effort, &mut out)
                        .await?;
                }
                if let Some(on) = needed.ultracode {
                    self.set_ultracode(terminal, on, &mut out).await?;
                }
                // After the model: whether fast mode can be turned on depends on the model the session uses then.
                if let Some(on) = needed.fast {
                    let switched = needed.model.filter(|_| !out.unapplied.contains(&SwitchField::Model));
                    self.set_fast(terminal, id, on, switched, &mut out).await?;
                }
                // Last: turning fast mode on can leave the permission mode it was in.
                if let Some(on) = item.plan {
                    self.set_plan(terminal, id, on, &mut out).await?;
                }
            }
            Ok(self
                .type_text(
                    terminal,
                    &item.text,
                    item.entered,
                    item.auto,
                    held.map(|h| h.until),
                    item.as_message,
                )
                .await?)
        }
        .await;
        let typed = match typed {
            Ok(t) => t,
            Err(e) => {
                // Its Enter may have been pressed: it is looked for in the transcript before it is typed again (as one
                // begun before a restart).
                if !item.auto {
                    item.recheck = true;
                }
                self.managed().unshift(id, item);
                let command = match e {
                    SwitchError::Failed(e) => return Err(e),
                    SwitchError::EnterNotTaken(command) => command,
                };
                let secs = UNSURE_RETRY.as_secs();
                later(
                    UNSURE_RETRY,
                    &format!("Claude Code did not take the Enter of {command} yet; trying the input again in {secs}s"),
                );
                out.warnings.push(format!(
                    "Claude Code がすぐに反応しなかったので、{secs} 秒後にやり直します。"
                ));
                self.emit_sessions();
                return Ok(Some(out));
            }
        };
        // Kept on a retry: the item and its Enter stay as they were. What it asked to switch is switched already; only
        // the text waits for the next try.
        let base = QueuedInput {
            id: item.id.clone(),
            text: item.text.clone(),
            auto: item.auto,
            as_message: item.as_message,
            while_busy: item.while_busy,
            kept_at: item.kept_at,
            saved_at: item.saved_at,
            typing_at: item.typing_at,
            ..QueuedInput::default()
        };
        match typed {
            TypeResult::NotTyped => {
                // A text whose Enter was pressed before stays marked so: it must never be pasted again.
                let again = if item.entered {
                    QueuedInput {
                        entered: true,
                        entered_at: Some(item.entered_at.unwrap_or(Int(entered_at))),
                        seen_busy: item.seen_busy,
                        entered_while_busy: item.entered_while_busy,
                        ..base
                    }
                } else {
                    base
                };
                self.managed().unshift(id, again);
                later(
                    if item.auto { AUTO_RETRY } else { RETRY },
                    "could not type the input; trying again later",
                );
                out.warnings
                    .push("入力欄に入れられませんでした。少ししてから送り直します。".into());
            }
            TypeResult::Unsure => {
                // Enter was pressed, but the box still held the text: Claude Code may take it late. It is never typed
                // again; a later look drops it if it was taken, and presses Enter only if the box still holds it.
                self.managed().unshift(
                    id,
                    QueuedInput {
                        entered: true,
                        entered_at: Some(item.entered_at.unwrap_or(Int(entered_at))),
                        entered_while_busy: busy || item.entered_while_busy,
                        ..base
                    },
                );
                let secs = UNSURE_RETRY.as_secs();
                later(
                    UNSURE_RETRY,
                    &format!("the input was not taken yet; looking again in {secs}s"),
                );
                out.warnings.push(format!(
                    "送ったことを画面で確かめられませんでした。{secs} 秒後に入力欄を見て、まだ残っていれば送ります。"
                ));
            }
            TypeResult::Sent => {
                // gasho-daemon's own commands (/rename) open no panel.
                let command = (!item.auto)
                    .then(|| item.text.trim_start())
                    .filter(|t| t.starts_with('/'))
                    .and_then(|t| t.split_whitespace().next());
                let pid = self.managed().get(id).map(|m| m.pid.0);
                match (command, pid) {
                    (Some(command), Some(pid)) => {
                        self.l()
                            .command_typed
                            .lock()
                            .unwrap()
                            .insert(terminal.to_string(), Instant::now());
                        match self.panel_after_command(terminal, pid).await {
                            Some(true) => {
                                log!("{name}: closed the panel that {} opened", aside(command));
                                self.l().command_typed.lock().unwrap().remove(terminal);
                                out.warnings
                                    .push(format!("{command} の画面は Gasho から操作できないので、閉じました。"));
                            }
                            Some(false) => {
                                log!("{name}: could not close the panel that {} opened", aside(command));
                                out.warnings.push(format!(
                                    "{command} の画面を閉じられませんでした。ターミナルで閉じてください。"
                                ));
                            }
                            None => {}
                        }
                    }
                    _ => {
                        self.l().command_typed.lock().unwrap().remove(terminal);
                    }
                }
                self.schedule_refresh(Duration::from_millis(500));
            }
        }
        self.emit_sessions();
        Ok(Some(out))
    }

    /// Right after a slash command was typed: waits up to COMMAND_PANEL_WAIT for a panel it opens, and closes it.
    /// Some(whether it was closed) when one opened; None when none did in time, or Claude works on the command, or
    /// waits for something else (such as a permission request), which is the person's to answer.
    async fn panel_after_command(&self, terminal: &str, pid: i64) -> Option<bool> {
        let until = Instant::now() + COMMAND_PANEL_WAIT;
        loop {
            let reg = read_registry(&self.cfg.claude_dir, Int(pid)).await;
            match reg.as_ref().and_then(|r| r.status.as_deref()) {
                // Claude works on the command: what opens from now on is not its panel.
                Some("busy") => {
                    self.l().command_typed.lock().unwrap().remove(terminal);
                    return None;
                }
                Some("waiting") if reg.as_ref().and_then(|r| r.waiting_for.as_deref()) != Some(DIALOG_OPEN) => {
                    return None;
                }
                // Claude Code can write its file before the panel is drawn: looked at again until it is.
                Some("waiting") => {
                    if let Some(closed) = self.close_command_panel(terminal, pid).await {
                        return Some(closed);
                    }
                }
                _ => {}
            }
            if Instant::now() >= until {
                return None;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// Whether Claude Code's file says that a dialog of its own is open: a command's panel, mostly.
    async fn waits_for_dialog(&self, pid: i64) -> bool {
        is_alive(pid)
            && read_registry(&self.cfg.claude_dir, Int(pid)).await.is_some_and(|r| {
                r.status.as_deref() == Some("waiting") && r.waiting_for.as_deref() == Some(DIALOG_OPEN)
            })
    }

    /// Whether a panel of Claude Code's own has the keys: its file says so, the prompt box is not at the bottom of the
    /// screen, and what has the keys is no question that Claude Code asks of its own (see other_question_open).
    async fn command_panel_open(&self, terminal: &str, pid: i64) -> bool {
        self.waits_for_dialog(pid).await
            && self
                .l()
                .terminals
                .screen(terminal)
                .await
                .is_ok_and(|s| !prompt_box_at_bottom(&screen_lines(&s.plain)) && !other_question_open(&s.plain))
    }

    /// Claude was seen working in the session (busy, or a tool call).
    pub(crate) fn saw_work(&self, session_id: &str) {
        self.l()
            .worked_at
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Instant::now());
    }

    /// Closes with Esc a panel that a slash command typed from Gasho opened in Claude Code (`/tasks`, `/add-dir <path>`
    /// asking whether to trust the folder, a plugin's command; see refused_command for the commands refused instead).
    /// Esc closes or cancels such a panel and changes nothing; /config takes two (the first leaves its list of
    /// settings). Only a panel that opened within COMMAND_PANEL_LATE of the command is closed: one opened later, from
    /// the terminal, is the person's. Some(whether it is closed now), or None when no panel is open.
    async fn close_command_panel(&self, terminal: &str, pid: i64) -> Option<bool> {
        if !self.command_panel_open(terminal, pid).await {
            return None;
        }
        for _ in 0..4 {
            if self.l().terminals.keys(terminal, &["Esc"]).await.is_err() {
                return Some(false);
            }
            self.wait_screen(
                terminal,
                |s| prompt_box_at_bottom(&screen_lines(&s.plain)),
                Duration::from_millis(1500),
                Duration::from_millis(150),
            )
            .await;
            if !self.command_panel_open(terminal, pid).await {
                break;
            }
        }
        // Claude Code writes its file once it has drawn the prompt box again.
        for _ in 0..10 {
            if !self.waits_for_dialog(pid).await {
                return Some(true);
            }
            sleep(Duration::from_millis(100)).await;
        }
        Some(false)
    }

    /// Types `text` into Claude Code's prompt box and presses Enter once, checking each step on the screen:
    /// - nothing is typed unless the prompt box is shown and no picker or dialog has the keys; a notice above the box
    ///   that has the keys is closed first (the feedback survey with "0", the offer to set up auto mode with Esc);
    /// - the box is emptied first (Claude Code may have put a stopped prompt back, or a key may have gone into it);
    /// - the text must be in the box before Enter, and the box must let go of it after Enter.
    ///
    /// Enter is never pressed twice for one paste. Unsure when, after Enter, the box has let go of the text only for
    /// Claude Code's question about resuming the conversation. With `entered` (an earlier call returned Unsure),
    /// nothing is typed: Enter is pressed again only if the box still holds the text. With `keep_typed`, a box that
    /// holds text is left as it is (someone may be typing in the terminal). With `hold_until` (#15: Claude works, and
    /// its tool calls are held until then), the offer to set up auto mode is left open, as Esc would stop Claude, and
    /// no key is pressed late.
    pub async fn type_input(
        &self,
        terminal: &str,
        text: &str,
        entered: bool,
        keep_typed: bool,
        hold_until: Option<Instant>,
    ) -> Result<TypeResult, String> {
        self.type_text(terminal, text, entered, keep_typed, hold_until, false)
            .await
    }

    /// `type_input`; with `as_message` (QueuedInput::as_message), Enter is pressed only while the box takes what it holds
    /// as a message: a box in shell mode is brought out of it first, and one that is in it once the text is in is
    /// emptied, and nothing is sent. A box that is collapsed with the text in it does not show its mode: it was seen out
    /// of shell mode before the paste.
    async fn type_text(
        &self,
        terminal: &str,
        text: &str,
        entered: bool,
        keep_typed: bool,
        hold_until: Option<Instant>,
        as_message: bool,
    ) -> Result<TypeResult, String> {
        let t = &self.l().terminals;
        let shell = move |s: &Screen| as_message && prompt_in_shell_mode(&s.plain);
        let step = Duration::from_millis(150);
        // A paste shows in the box, and an Enter lets go of it, some 10-20 ms after the key (Claude Code 2.1.328).
        let key_step = Duration::from_millis(50);
        let in_time = || hold_until.is_none_or(|h| Instant::now() + TOOL_HOLD_MARGIN < h);
        // A command's panel takes the place of the box (panel_after_command closes it).
        let command = text.trim_start().starts_with('/');
        // Taken: the box lets go of the text, or what Claude Code opens takes the place of the box. A screen whose box
        // cannot be read says neither: the text may still be in it (4rtofl/Gasho.Daemon#363).
        let taken = move |s: &Screen| match typed_in_box(s) {
            Some(_) => !prompt_holds(s, text),
            None => {
                command || dialog_open(&s.plain) || question_dialog(&s.plain).is_some() || tasks_dialog_open(&s.plain)
            }
        };
        let enter = || async {
            if let Err(e) = t.keys(terminal, &["Enter"]).await {
                // The key may have reached the pane before the call failed.
                log!("pressing Enter failed {e}", e = aside(&e));
                return TypeResult::Unsure;
            }
            // Taken: the box lets go of the text (or a picker, such as /model's, takes its place).
            let ms = match hold_until {
                Some(h) => self.l().enter_wait.min(h.saturating_duration_since(Instant::now())),
                None => self.l().enter_wait,
            };
            match self.wait_screen(terminal, taken, ms, key_step).await {
                // Claude Code's question about resuming the conversation took the place of the box, and maybe the
                // Enter: the text stays in the box behind it (flush_in answers it, and looks at the box again).
                Some(s) if resume_question_shown(&s.plain) => TypeResult::Unsure,
                Some(_) => TypeResult::Sent,
                None => TypeResult::Unsure,
            }
        };
        // A collapsed box's hidden lines are emptied too.
        let clear = |s: Screen| async move {
            let lines = prompt_box_height(&s.plain).unwrap_or(1);
            t.keys(terminal, &clear_prompt_keys(lines)).await
        };
        // The prompt box is mostly there already. Right after a picker or a command, Claude Code is still redrawing;
        // wait for the box then.
        let ready = match t.screen(terminal).await {
            Ok(s) if typed_in_box(&s).is_some() => Some(s),
            _ => {
                self.wait_screen(
                    terminal,
                    |s: &Screen| typed_in_box(s).is_some(),
                    Duration::from_secs(3),
                    step,
                )
                .await
            }
        };
        let Some(mut ready) = ready else {
            return Ok(TypeResult::NotTyped);
        };
        if entered {
            // Taken after all if the box no longer holds the text. Otherwise press Enter, unless a notice above the
            // box has the keys.
            if !prompt_holds(&ready, text) {
                return Ok(TypeResult::Sent);
            }
            if notice_key(&ready.plain).is_some() || shell(&ready) || !in_time() {
                return Ok(TypeResult::NotTyped);
            }
            return Ok(enter().await);
        }
        let key = notice_key(&ready.plain);
        if (key == Some("Esc") && hold_until.is_some()) || !in_time() {
            return Ok(TypeResult::NotTyped);
        }
        if let Some(key) = key {
            t.keys(terminal, &[key]).await?;
            // Decide on what the screen shows now: had the notice not taken the key, a "0" is in the box.
            match self
                .wait_screen(
                    terminal,
                    |s: &Screen| notice_key(&s.plain).is_none() && typed_in_box(s).is_some(),
                    Duration::from_millis(1500),
                    step,
                )
                .await
            {
                Some(s) => ready = s,
                None => return Ok(TypeResult::NotTyped),
            }
        }
        if typed_in_box(&ready).is_some_and(|b| !b.is_empty()) || shell(&ready) {
            if keep_typed {
                return Ok(TypeResult::NotTyped);
            }
            clear(ready).await?;
            if self
                .wait_screen(
                    terminal,
                    |s: &Screen| typed_in_box(s).as_deref() == Some("") && !shell(s),
                    Duration::from_millis(1500),
                    step,
                )
                .await
                .is_none()
                || !in_time()
            {
                return Ok(TypeResult::NotTyped);
            }
        }
        t.paste(terminal, text).await?;
        // Enter only once the text is in the box. Otherwise an empty box after Enter could not tell "sent" from
        // "never typed" (a redraw can drop a paste).
        if self
            .wait_screen(
                terminal,
                |s: &Screen| prompt_holds(s, text),
                Duration::from_secs(2),
                key_step,
            )
            .await
            .is_none_or(|s| shell(&s))
            || !in_time()
        {
            if let Ok(s) = t.screen(terminal).await
                && (typed_in_box(&s).is_some_and(|b| !b.is_empty()) || shell(&s))
            {
                clear(s).await?;
            }
            return Ok(TypeResult::NotTyped);
        }
        Ok(enter().await)
    }

    /// Closes the /model picker, and the question it may have asked, with Esc (nothing is changed). Closed means that
    /// the prompt box is back and nothing else has the keys; fails when that does not happen, so nothing is typed into
    /// them.
    pub(crate) async fn close_picker(&self, terminal: &str) -> Result<(), String> {
        for _ in 0..3 {
            self.l().terminals.keys(terminal, &["Esc"]).await?;
            if self
                .wait_screen(
                    terminal,
                    |s| prompt_box_lines(&s.plain).is_some() && !dialog_open(&s.plain),
                    Duration::from_secs(3),
                    Duration::from_millis(200),
                )
                .await
                .is_some()
            {
                return Ok(());
            }
        }
        Err("the /model picker did not close".into())
    }

    /// Closes Claude Code's list of background tasks with Esc.
    pub(crate) async fn close_tasks(&self, terminal: &str) {
        let t = &self.l().terminals;
        for _ in 0..3 {
            if !t.screen(terminal).await.is_ok_and(|s| tasks_dialog_open(&s.plain)) {
                return;
            }
            if t.keys(terminal, &["Esc"]).await.is_err() {
                break;
            }
            if self
                .wait_screen(
                    terminal,
                    |s| !tasks_dialog_open(&s.plain),
                    Duration::from_millis(1500),
                    Duration::from_millis(150),
                )
                .await
                .is_some()
            {
                return;
            }
        }
        log!(
            "could not close the list of background tasks in {}",
            terminal_label(terminal)
        );
    }

    // ---- renaming, ending and removing ----

    /// Renames a session started from Gasho: in Gasho at once, and in Claude Code with /rename, which also renames its
    /// Remote Control session (the name in the official apps). /rename is typed like an input, so only while the
    /// session is idle: it waits while the session works. A /rename still waiting is replaced, not sent too.
    pub async fn rename(self: &Arc<Self>, session_id: &str, name: &str, request_id: &str) -> CommandResult {
        if self.codex.has(session_id) {
            return self.rename_codex(session_id, name).await;
        }
        if self.acp_has(session_id) {
            return self.rename_antigravity(session_id, name).await;
        }
        let Some((id, terminal, hibernated)) = self
            .managed()
            .find(session_id)
            .map(|m| (m.session_id.clone(), m.terminal.clone(), m.hibernated.is_some()))
        else {
            return error("このセッションの名前は変えられません。変えられるのは、Gasho が起動したセッションだけです。");
        };
        let checked = match session_name(name) {
            Ok(n) => n,
            Err(e) => return error(e),
        };
        if hibernated {
            // Told to Claude Code once it runs again (see wake); renaming is no reason to bring it back.
            {
                let mut m = self.managed();
                m.named(&id);
                m.set_name(&id, &checked);
                if let Some(h) = m.get_mut(&id).and_then(|s| s.hibernated.as_mut()) {
                    h.renamed = Some(true);
                }
            }
            self.save_managed().await;
            log!("renaming hibernated {id} to \"{}\"", aside(&checked));
            self.emit_sessions();
            return CommandResult {
                queued: Some(false),
                ..result(true)
            };
        }
        // Also a name from the first message still waiting: the one asked for now wins.
        {
            let mut m = self.managed();
            m.drop_where(&id, |i| is_rename(&i.text));
            m.named(&id);
            m.set_name(&id, &checked);
        }
        // /clear may have given the session its new id meanwhile: the /rename waits under that one.
        let id = self.managed().find(&id).map_or(id, |m| m.session_id.clone());
        // Other inputs waiting go first, and typing them can take long: the answer does not wait for them.
        let ahead = self.managed().pending(&id) > 0;
        self.managed().enqueue(
            &id,
            QueuedInput {
                id: Some(request_id.into()),
                text: rename_command(&checked),
                ..QueuedInput::default()
            },
        );
        // Saved with the name, before the /rename is typed (see `input`).
        self.save_managed().await;
        log!("renaming {id} to \"{}\"", aside(&checked));
        self.emit_sessions();
        let expired = self.expired_warning(&id);
        if ahead {
            return CommandResult {
                queued: Some(true),
                warning: expired,
                ..result(true)
            };
        }
        let mut warnings: Vec<String> = expired.into_iter().collect();
        match self.flush_input(&id).await {
            // The queue may have held earlier inputs: what happened to those is not this request's to report.
            Ok(Some(o)) if o.id.as_deref() == Some(request_id) => warnings.extend(o.warnings),
            Ok(_) => {}
            Err(e) => {
                log!("could not send /rename to {id} yet {e}", e = aside(&e));
                warnings.push(
                    "Claude Code の画面を操作できませんでした。名前の変更は待たせてあり、あとで送ります。".into(),
                );
            }
        }
        self.emit_sessions();
        let now = self
            .managed()
            .by_terminal(&terminal)
            .map(|m| m.session_id.clone())
            .unwrap_or(id);
        CommandResult {
            queued: Some(self.managed().pending(&now) > 0),
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
            ..result(true)
        }
    }

    /// Ends Claude Codes started outside Gasho (session.end), with SIGTERM to the process `claude agents` lists for
    /// each; their conversations are kept.
    pub async fn end(self: &Arc<Self>, session_ids: &[String]) -> CommandResult {
        // A Claude Code that a plugin runs in its own folder is no session, and is never signalled.
        let rows: Vec<AgentRow> = match self.list_claude(None).await {
            Ok(r) => r
                .into_iter()
                .filter(|r| {
                    r.cwd
                        .as_deref()
                        .is_none_or(|c| !is_inside(Path::new(c), &self.cfg.plugin_data_dir))
                })
                .collect(),
            Err(e) => return error(e),
        };
        let own = self.l().own_pids.lock().unwrap().clone();
        if session_ids.iter().any(|id| {
            self.managed().has(id)
                || rows
                    .iter()
                    .any(|r| r.session_id.as_deref() == Some(id) && r.pid.is_some_and(|p| own.contains(&p.0)))
        }) {
            return error(
                "Gasho が起動したセッションは、ここでは終了できません。終了するときは、セッションを削除してください。",
            );
        }
        let label = |id: &str| {
            let info = self.tracked_info(id);
            info.as_ref()
                .and_then(|i| {
                    i.title
                        .clone()
                        .filter(|t| !t.is_empty())
                        .or(i.name.clone().filter(|n| !n.is_empty()))
                })
                .unwrap_or_else(|| id.chars().take(8).collect())
        };
        let mut ended: Vec<String> = Vec::new();
        let mut signalled: Vec<(String, i64)> = Vec::new();
        let mut no_process: Vec<String> = Vec::new();
        for id in session_ids {
            match rows.iter().find(|r| r.session_id.as_deref() == Some(id)) {
                None => ended.push(id.clone()),
                Some(r) => match r.pid.filter(|p| p.0 != 0) {
                    None => no_process.push(id.clone()),
                    Some(p) => signalled.push((id.clone(), p.0)),
                },
            }
        }
        for (_, pid) in &signalled {
            signal(*pid, gasho_os::process::SIGTERM);
        }
        let mut waited = Duration::ZERO;
        while waited < self.l().end_wait && signalled.iter().any(|(_, p)| is_alive(*p)) {
            sleep(Duration::from_millis(250)).await;
            waited += Duration::from_millis(250);
        }
        let running: Vec<String> = signalled
            .iter()
            .filter(|(_, p)| is_alive(*p))
            .map(|(id, _)| id.clone())
            .collect();
        let newly: Vec<String> = signalled
            .iter()
            .filter(|(id, _)| !running.contains(id))
            .map(|(id, _)| id.clone())
            .collect();
        ended.extend(newly);
        if !ended.is_empty() {
            let labels: Vec<String> = ended.iter().map(|id| by_name(&label(id), id)).collect();
            log!("ended Claude Code outside Gasho: {}", labels.join(", "));
        }
        let mut problems = Vec::new();
        if !running.is_empty() {
            let labels: Vec<String> = running.iter().map(|id| label(id)).collect();
            problems.push(format!(
                "次の会話の Claude Code は終了しませんでした。元の端末で終了してください：{}",
                labels.join("、")
            ));
        }
        if !no_process.is_empty() {
            let labels: Vec<String> = no_process.iter().map(|id| label(id)).collect();
            problems.push(format!(
                "次の会話はバックグラウンドで動いているため、終了できません：{}",
                labels.join("、")
            ));
        }
        self.refresh_wait().await;
        if ended.is_empty() {
            return error(if problems.is_empty() {
                "終了する会話がありません。".to_string()
            } else {
                problems.join(" ")
            });
        }
        CommandResult {
            ended: Some(ended),
            warning: (!problems.is_empty()).then(|| problems.join(" ")),
            ..result(true)
        }
    }

    /// Removes a session started from Gasho. Claude Code is asked to end with SIGTERM, as on a shutdown: it ends its
    /// Remote Control session, and its conversation is kept (`claude --resume` lists it). Then its terminal is closed,
    /// which ends whatever still runs in it. Only a process that `claude agents` lists with this session's id is
    /// signalled, so a PID used again by another process is never hit. Removed, its tab is no longer pinned, whoever
    /// asked: a screen, `gasho-daemon session remove`, a Reaction's conversation, or a worktree's removal.
    pub async fn remove(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let r = self.remove_session(session_id).await;
        if r.ok {
            self.l().pins.set(session_id, false);
            self.browsers.remove(session_id).await;
        }
        r
    }

    async fn remove_session(self: &Arc<Self>, session_id: &str) -> CommandResult {
        if self.codex.has(session_id) {
            log!("removing Codex's session {session_id}; its conversation stays with Codex");
            let r = self.codex.remove(session_id).await;
            let _ = std::fs::remove_dir_all(self.attachments_of(session_id));
            return r;
        }
        if let Some(acp) = self.acp_of(session_id) {
            log!(
                "removing {}'s session {session_id}; its conversation stays with the agent",
                acp.flavor().name
            );
            let r = acp.remove(session_id).await;
            let _ = std::fs::remove_dir_all(self.attachments_of(session_id));
            return r;
        }
        if !self.managed().has(session_id) {
            return error("このセッションは削除できません。削除できるのは、Gasho が起動したセッションだけです。");
        }
        // One going to sleep or coming back is removed as what it turns out to be.
        self.settled_asleep(session_id).await;
        let Some(m) = self.managed().get(session_id).cloned() else {
            return error("このセッションは削除できません。削除できるのは、Gasho が起動したセッションだけです。");
        };
        // Its Claude Code and terminal have ended already; its PID may be another process's by now.
        let asleep = m.hibernated.is_some();
        // From here on nothing is typed into it, and Gasho no longer shows it.
        if !asleep {
            self.l().own_pids.lock().unwrap().insert(m.pid.0);
        }
        self.managed().remove(session_id);
        if asleep {
            self.state.lock().unwrap().tracked.shift_remove(session_id);
        }
        self.l().settle_until.lock().unwrap().remove(session_id);
        self.forget_late_picker(session_id);
        self.save_managed().await;
        self.emit_sessions();
        if !asleep {
            self.end_claude(&m, session_id).await;
        }
        for dir in self.attachments_of_session(&m) {
            let _ = std::fs::remove_dir_all(dir);
        }
        self.count_removed(session_id).await;
        log!(
            "removed session {}; closed its terminal {}",
            named(&m.name, session_id),
            terminal_label(&m.terminal)
        );
        // Not waited for: a large folder takes a while, and the session is removed whether or not this works.
        let d = self.clone();
        let id = session_id.to_string();
        tokio::spawn(async move { d.remove_claude_tmp(&id, m.pid.0).await });
        self.refresh_wait().await;
        result(true)
    }

    /// Ends a session's Claude Code with SIGTERM, which keeps its conversation, and closes its terminal, which ends
    /// whatever still runs in it. One that does not end in time is killed with its terminal.
    pub(crate) async fn end_claude(&self, m: &ManagedSession, session_id: &str) {
        let rows = self.list_claude(m.account.as_deref()).await.unwrap_or_default();
        let ours = rows
            .iter()
            .find(|r| r.pid == Some(m.pid))
            .is_some_and(|r| r.session_id.as_deref() == Some(session_id));
        if !ours {
            self.l().own_pids.lock().unwrap().remove(&m.pid.0);
        }
        if ours {
            signal(m.pid.0, gasho_os::process::SIGTERM);
            let mut waited = Duration::ZERO;
            while waited < REMOVE_WAIT && is_alive(m.pid.0) {
                sleep(Duration::from_millis(250)).await;
                waited += Duration::from_millis(250);
            }
        }
        self.l().terminals.kill(&m.terminal).await;
        if ours && is_alive(m.pid.0) {
            log!("{} did not end; stopping it", by_name(&m.name, session_id));
            signal(m.pid.0, gasho_os::process::SIGKILL);
        }
    }

    /// Removes the temporary folder of a session just removed, once its Claude Code has ended. If it has not, or if
    /// the folder is still needed, it stays, and the regular clean-up removes it when it is no longer used.
    async fn remove_claude_tmp(&self, session_id: &str, pid: i64) {
        let mut waited = Duration::ZERO;
        while waited < CLAUDE_END_WAIT && is_alive(pid) {
            sleep(Duration::from_millis(100)).await;
            waited += Duration::from_millis(100);
        }
        if is_alive(pid)
            || self.claude_tmp_needed(session_id)
            || self.tmp_shown_by_others(Some(session_id)).await.contains(session_id)
        {
            log!("the temporary folder of {session_id} is left for the regular clean-up");
            return;
        }
        if let Err(e) = remove_session_tmp(&self.cfg.claude_tmp_dir, session_id, uid()) {
            log!("could not remove the temporary folder of {session_id} {e}");
        }
    }

    /// Whether the temporary folder of `id` is needed by another session: one Gasho keeps that may write to it or was
    /// forked from it, or a conversation being opened again. A running session whose conversation shows an image or
    /// video from it is told by tmp_shown_by_others, which reads the conversations.
    fn claude_tmp_needed(&self, id: &str) -> bool {
        self.managed().needs_tmp_of(id) || self.opening_claude_tmp(id)
    }

    /// Whether a Claude Code is being started on this conversation, and may not be listed yet.
    fn opening_claude_tmp(&self, session_id: &str) -> bool {
        let mut opening = self.l().claude_tmp_opening.lock().unwrap();
        match opening.get(session_id) {
            Some(until) if *until > Instant::now() => true,
            Some(_) => {
                opening.remove(session_id);
                false
            }
            None => false,
        }
    }

    /// Removes the temporary folders left behind by sessions that no longer run (Claude Code crashed, or ended while
    /// gasho-daemon was stopped). Without the list of what runs, nothing is removed. A process's folder in `s`
    /// (claude_tmp.rs) is kept while a Claude Code that may have made it runs (made_for_running), or while the
    /// transcript of a session this daemon follows names it as a scratchpad.
    pub async fn sweep_claude_tmp(self: &Arc<Self>) {
        if self.l().sweeping_claude_tmp.swap(true, Ordering::SeqCst) {
            return;
        }
        match self.list_claude(None).await {
            Ok(rows) => {
                let started: Vec<Option<i64>> = rows.iter().map(|r| r.started_at.map(|s| s.0)).collect();
                let running: HashSet<String> = rows.into_iter().filter_map(|r| r.session_id).collect();
                let shown = self.tmp_shown_by_others(None).await;
                let scratchpads = self.tmp_of_tracked_scratchpads().await;
                let d = self.clone();
                let swept = tokio::task::spawn_blocking(move || {
                    let own = own_dir(&d.cfg.claude_tmp_dir, uid());
                    let keep = |id: &str| {
                        if running.contains(id) || scratchpads.contains(id) {
                            return true;
                        }
                        if id
                            .strip_prefix(PROCESS_TMP_DIR)
                            .and_then(|n| n.strip_prefix(std::path::is_separator))
                            .is_some_and(is_process_tmp_name)
                            && made_for_running(&own.join(id), &started)
                        {
                            return true;
                        }
                        let tracked = d.state.lock().unwrap().tracked.contains_key(id);
                        tracked || shown.contains(id) || d.claude_tmp_needed(id)
                    };
                    sweep_claude_tmp(&d.cfg.claude_tmp_dir, keep, now_ms(), CLAUDE_TMP_MAX_AGE, uid())
                })
                .await;
                if let Ok(r) = swept {
                    if !r.removed.is_empty() {
                        log!(
                            "removed {} temporary folder(s) of sessions that no longer run ({} bytes)",
                            r.removed.len(),
                            r.removed_bytes
                        );
                    }
                    for (dir, e) in r.failed {
                        log!("could not remove the temporary folder {} {e}", dir.display());
                    }
                }
            }
            Err(e) => log!("could not clean up the temporary folders of Claude Code {e}"),
        }
        self.l().sweeping_claude_tmp.store(false, Ordering::SeqCst);
    }

    // ---- what a refresh does for them ----

    /// Sessions started from Gasho whose Claude Code `claude agents` lists under another id: /clear (or /resume) made
    /// it go on in the same process with another conversation. The session stays Gasho's under the new id, with what is
    /// kept for it. A process that started after the session was recorded is another Claude Code that got the same PID.
    pub async fn follow_new_ids(self: &Arc<Self>, rows: &[AgentRow]) {
        let moves: Vec<(String, String, String)> = self
            .managed()
            .all()
            // A hibernated session's PID is that of a Claude Code that has ended: another process may have it by now.
            .filter(|m| m.hibernated.is_none())
            .filter_map(|m| {
                let row = rows
                    .iter()
                    .find(|r| r.pid == Some(m.pid) && r.session_id.as_deref().is_some_and(|s| !s.is_empty()))?;
                let to = row.session_id.clone()?;
                if to == m.session_id || row.started_at.is_some_and(|s| s.0 > m.launched_at.0) {
                    return None;
                }
                Some((m.session_id.clone(), to, m.name.clone()))
            })
            .collect();
        let mut changed = false;
        for (from, to, name) in moves {
            if self.managed().has(&to) {
                continue;
            }
            // gasho-daemon was not running when it went on under a new id: what its earlier conversation says is read
            // now.
            if !self.state.lock().unwrap().tracked.contains_key(&from) {
                self.read_left_behind(&from, &name).await;
            }
            if !self.managed().rekey(&from, &to) {
                continue;
            }
            self.l().pins.rekey(&from, &to);
            self.browsers.rekey(&from, &to);
            self.l().scheduled.rekey(&from, &to);
            self.l().following_new_ids.store(true, Ordering::SeqCst);
            {
                let mut settle = self.l().settle_until.lock().unwrap();
                if let Some(v) = settle.remove(&from) {
                    settle.insert(to.clone(), v);
                }
            }
            self.move_late_picker(&from, &to);
            log!(
                "{}: Claude Code went on with another conversation ({to}) in place of {from}",
                aside(&name)
            );
            changed = true;
        }
        if changed {
            self.save_managed().await;
        }
    }

    /// After a refresh: the PIDs of Claude Codes that have ended are no longer Gasho's own, the sessions whose Claude
    /// Code has ended are forgotten, and the waiting inputs are typed.
    pub async fn after_refresh(self: &Arc<Self>, rows: &[AgentRow], seen: &HashSet<String>) {
        // One that ended while `claude agents` was read is still in rows.
        self.l()
            .own_pids
            .lock()
            .unwrap()
            .retain(|pid| is_alive(*pid) || rows.iter().any(|r| r.pid == Some(Int(*pid))));
        self.forget_ended_sessions(seen).await;
    }

    /// Once a refresh has ended: the waiting inputs are typed, and the first one starts the clean-up.
    pub fn refreshed(self: &Arc<Self>) {
        self.flush_waiting_inputs();
        if !self.l().sessions_read.swap(true, Ordering::SeqCst) {
            let d = self.clone();
            tokio::spawn(async move { d.sweep_claude_tmp().await });
        }
    }

    /// What the screens of the sessions started from Gasho show now wins over the transcript: the line above the prompt
    /// box ("◐ medium · ultracode · /effort", shown for a while after a change), the "ultracode" in the rule above the
    /// box, and, before the first message, the model in the welcome banner (readManagedScreens), with the permission
    /// dialogs it shows (#15). When the model names are unknown or old, one idle session's /model picker is opened and
    /// closed again (Esc) to read them (models.rs).
    ///
    /// The screens are read all at once, each for REFRESH_SCREEN_WAIT at most. A session whose terminal does not answer
    /// in time (its host stopped or swapped out) keeps what its screen showed last, until it answers again.
    #[cfg(all(test, unix))]
    pub async fn read_managed_screens(self: &Arc<Self>) {
        self.read_managed_screens_of(None).await;
    }

    /// As read_managed_screens, of `only`'s sessions (None: all of them). The model names are looked at again only
    /// when all of them were read: only then is it known which terminals did not answer.
    pub(crate) async fn read_managed_screens_of(self: &Arc<Self>, only: Option<&HashSet<String>>) {
        let mut sessions: Vec<(String, String)> = {
            let flushing = self.l().flushing.lock().unwrap().clone();
            self.managed()
                .all()
                .filter(|m| crate::daemon::reads(only, &m.session_id))
                .filter(|m| m.hibernated.is_none() && !flushing.contains(&m.terminal))
                .map(|m| (m.session_id.clone(), m.terminal.clone()))
                .collect()
        };
        let planning: Vec<Option<bool>> = {
            let s = self.state.lock().unwrap();
            sessions.retain(|(id, _)| s.tracked.contains_key(id));
            sessions.iter().map(|(id, _)| s.tracked[id].plan).collect()
        };
        let terminals = &self.l().terminals;
        let screens = futures_util::future::join_all(sessions.iter().map(|(_, terminal)| async move {
            tokio::time::timeout(REFRESH_SCREEN_WAIT, terminals.screen(terminal))
                .await
                .ok()
                .and_then(Result::ok)
        }))
        .await;
        let mut unanswered = HashSet::new();
        for (((id, terminal), planned), screen) in sessions.into_iter().zip(planning).zip(screens) {
            let Some(screen) = screen.map(|s| s.plain) else {
                unanswered.insert(terminal);
                continue;
            };
            self.note_dialog(
                &id,
                crate::dialogs::permission_dialog_text(&screen),
                crate::screen::question_dialog(&screen),
            );
            let state = status_line(&screen);
            self.screen_shows(
                &id,
                state,
                prompt_rule_ultracode(&screen),
                prompt_fast(&screen),
                banner_model(&screen),
            )
            .await;
            // Not when an input switches it since the screen was read.
            let switching = self.l().flushing.lock().unwrap().contains(&terminal);
            if let Some(mode) = mode_shown(&screen).filter(|_| !switching)
                && self.tracked_info(&id).is_some_and(|i| i.plan == planned)
            {
                self.note_plan(&id, mode, self.mode_in_hooks(&id).as_deref());
            }
            if let Some((effort, _)) = state {
                self.remember_effort(&id, effort).await;
            }
            self.close_probe_picker(&id, &terminal, &screen).await;
        }
        if only.is_none() {
            self.probe_models_when_stale(&unanswered).await;
        }
    }

    /// Managed sessions whose Claude Code has exited: drop them and close their terminal.
    async fn forget_ended_sessions(self: &Arc<Self>, seen: &HashSet<String>) {
        let ended: Vec<ManagedSession> = self
            .managed()
            .all()
            .filter(|m| m.hibernated.is_none() && !seen.contains(&m.session_id) && !is_alive(m.pid.0))
            .cloned()
            .collect();
        let mut changed = false;
        for m in ended {
            let flushing = self.l().flushing.lock().unwrap().contains(&m.terminal);
            if m.woken_from.is_some() && (flushing || self.managed().has_kept(&m.session_id)) {
                // Once typing has stopped, what it was typing is back on the queue.
                if flushing {
                    continue;
                }
                self.back_to_hibernation(&m).await;
                changed = true;
                continue;
            }
            self.managed().remove(&m.session_id);
            self.l().settle_until.lock().unwrap().remove(&m.session_id);
            self.forget_late_picker(&m.session_id);
            self.l().terminals.kill(&m.terminal).await;
            for dir in self.attachments_of_session(&m) {
                let _ = std::fs::remove_dir_all(dir);
            }
            log!(
                "session {} ended; closed its terminal {}",
                by_name(&m.name, &m.session_id),
                terminal_label(&m.terminal)
            );
            changed = true;
        }
        if changed {
            self.save_managed().await;
        }
    }

    /// The Claude Code of a session that had come back ended before the inputs kept for it were typed. They stay, and
    /// the screen says so and can try again: starting it by itself could go on failing the same way.
    async fn back_to_hibernation(self: &Arc<Self>, m: &ManagedSession) {
        {
            let mut mg = self.managed();
            if let Some(s) = mg.get_mut(&m.session_id) {
                let mut h = s.woken_from.take().unwrap_or_default();
                h.resume_error = Some(ENDED_WITH_INPUTS.into());
                s.hibernated = Some(h);
            }
            mg.recheck_typed(&m.session_id);
        }
        self.l().settle_until.lock().unwrap().remove(&m.session_id);
        self.forget_late_picker(&m.session_id);
        self.l().terminals.kill(&m.terminal).await;
        self.track_hibernated(&m.session_id).await;
        log!(
            "{} ended before the inputs kept for it were typed; it is hibernated again",
            named(&m.name, &m.session_id)
        );
    }

    /// The sessions as they are sent: those Gasho is starting or removing are left out (sent, they would show as ones
    /// opened outside Gasho), and those it started carry what Gasho keeps of them.
    pub fn launched_view(&self, sessions: Vec<SessionInfo>) -> Vec<SessionInfo> {
        let own = self.l().own_pids.lock().unwrap().clone();
        // Before the sessions' lock: the automations' is never taken inside it the other way round.
        let reactions = self.automation_ids();
        let mg = self.managed();
        sessions
            .into_iter()
            .filter(|i| mg.has(&i.session_id) || !i.pid.is_some_and(|p| own.contains(&p.0)))
            .map(|mut i| {
                let Some(m) = mg.get(&i.session_id) else { return i };
                // A session started from Gasho keeps the name it was given (also its Remote Control name).
                i.name = Some(m.name.clone());
                i.managed = Some(true);
                // For `gasho-daemon attach`: a hibernated session has no terminal until it is back.
                i.terminal = m.hibernated.is_none().then(|| m.terminal.clone());
                let pending = mg.pending_inputs(&i.session_id);
                i.pending_inputs = (pending > 0).then_some(Int(pending as i64));
                let attachments = self.attachments_of(&i.session_id);
                i.queued_inputs = Some(
                    mg.waiting(&i.session_id)
                        .iter()
                        .filter_map(|q| waiting_input(q, &attachments))
                        .collect(),
                );
                i.previous_session_ids = m.previous_ids.clone();
                i.launched_by = m.launched_by.as_ref().map(|lb| parent_now(&mg, lb));
                i.profile = m.profile();
                i.simplify = m.simplify.then_some(true);
                i.orchestration = (m.orchestration && !m.switched.off).then_some(true);
                i.account.clone_from(&m.account);
                i.cvp = self.session_cvp(m.account.as_deref());
                // A Reaction's conversation (reactions.rs): known by its folder.
                i.automation_id = self.reaction_of_folder(&m.cwd).filter(|id| reactions.contains(id));
                i.reaction_id.clone_from(&m.reaction_id);
                if let Some(h) = &m.hibernated {
                    self.hibernated_info(&i.session_id.clone(), h, &mut i);
                } else if pending > 0 && self.l().resume_blocked.lock().unwrap().contains(&m.terminal) {
                    // Claude Code's file may say idle meanwhile (see flush_in).
                    i.status = SessionStatus::Waiting;
                    i.waiting_for = Some(resume_waiting_for(&m.terminal));
                }
                i
            })
            .collect()
    }

    // ---- worktrees ----

    /// Removes a worktree with the sessions in it (worktree.remove). Nothing is removed while the worktree has changes
    /// that would be lost (unless `force`), nor when a session in it does not end. Those started outside Gasho are ended
    /// first (that can fail); those started from Gasho are then removed as with remove. The changes are counted again
    /// after the sessions have ended, as a session may have written files meanwhile.
    pub async fn remove_worktree(
        self: &Arc<Self>,
        path: &str,
        branch: Option<&str>,
        force: bool,
        pushed: &[String],
    ) -> CommandResult {
        // It is removed though it is used.
        self.remove_worktree_if(path, branch, force, pushed, None)
            .await
            .unwrap_or_else(error)
    }

    /// `remove_worktree`; with `unused_for`, only when nothing uses the worktree (worktree_in_use): by what (Err),
    /// otherwise, with nothing ended nor removed.
    pub(crate) async fn remove_worktree_if(
        self: &Arc<Self>,
        path: &str,
        branch: Option<&str>,
        force: bool,
        pushed: &[String],
        unused_for: Option<Duration>,
    ) -> Result<CommandResult, String> {
        let w = match removable_worktree(path).await {
            Ok(w) => w,
            Err(e) => return Ok(error(e)),
        };
        let used = || async {
            match unused_for {
                Some(d) => self.worktree_in_use(Path::new(&w.path), d).await,
                None => None,
            }
        };
        if let Some(why) = used().await {
            return Err(why);
        }
        if let Some(b) = branch
            && Some(b) != w.branch.as_deref()
        {
            return Ok(error(format!(
                "ブランチ {b} は、この worktree が checkout しているブランチではありません。"
            )));
        }
        let check = || async {
            if force {
                return None;
            }
            match worktree_changes(Path::new(&w.path), pushed).await {
                Ok(changes) => changes_problem(&changes).map(|problem| CommandResult {
                    changes: Some(changes),
                    ..error(problem)
                }),
                Err(e) => Some(error(e)),
            }
        };
        if let Some(refused) = check().await {
            return Ok(refused);
        }
        // Looked at again right before the sessions are ended: counting the changes took a while. One left out of the
        // list meanwhile would be taken as ended below.
        if unused_for.is_some() {
            self.refresh_wait().await;
        }
        if let Some(why) = used().await {
            return Err(why);
        }
        let top = Path::new(&w.path);
        let own: Vec<String> = self
            .managed()
            .all()
            .filter(|s| is_inside(Path::new(&s.cwd), top))
            .map(|s| s.session_id.clone())
            .collect::<Vec<_>>()
            .into_iter()
            .chain(
                self.codex
                    .sessions()
                    .into_iter()
                    .chain(self.antigravity.sessions())
                    .chain(self.qwen.sessions())
                    .chain(self.codex_acp.sessions())
                    .filter(|s| is_inside(Path::new(&s.cwd), top))
                    .map(|s| s.session_id),
            )
            .collect();
        let outside: Vec<String> = {
            let st = self.state.lock().unwrap();
            st.tracked
                .values()
                .filter(|i| is_inside(Path::new(&i.cwd), top) && !own.contains(&i.session_id))
                .map(|i| i.session_id.clone())
                .collect()
        };
        let outside: Vec<String> = outside.into_iter().filter(|id| !self.managed().has(id)).collect();
        let mut ended: Vec<String> = Vec::new();
        let with_ended = |r: CommandResult, ended: &Vec<String>| CommandResult {
            ended: (!ended.is_empty()).then(|| ended.clone()),
            ..r
        };
        if !outside.is_empty() {
            let r = self.end(&outside).await;
            ended.extend(r.ended.clone().unwrap_or_default());
            if !r.ok || r.warning.is_some() {
                let why = r.error.or(r.warning).unwrap_or_default();
                return Ok(with_ended(
                    error(format!("{why} worktree は削除していません。")),
                    &ended,
                ));
            }
        }
        let mut failed = Vec::new();
        for id in &own {
            if self.remove(id).await.ok {
                ended.push(id.clone());
            } else {
                failed.push(id.clone());
            }
        }
        if !failed.is_empty() {
            return Ok(with_ended(
                error(format!(
                    "終了できないセッションがあるため、worktree は削除していません：{}",
                    failed.join("、")
                )),
                &ended,
            ));
        }
        if let Some(late) = check().await {
            return Ok(with_ended(late, &ended));
        }
        // One began to start while the others were ended.
        if unused_for.is_some() && self.l().starting.inside(top) {
            if ended.is_empty() {
                return Err(STARTING.into());
            }
            let why = format!("{STARTING} worktree は削除していません。");
            return Ok(with_ended(error(why), &ended));
        }
        let warning = match remove_worktree(&w, force, branch.is_some()).await {
            Ok(w) => w,
            Err(e) => return Ok(with_ended(error(e), &ended)),
        };
        log!(
            "removed worktree {}{}{}{}",
            w.path,
            match branch {
                Some(b) if warning.is_none() => format!(" and branch {b}"),
                _ => String::new(),
            },
            if force { " (forced)" } else { "" },
            if ended.is_empty() {
                String::new()
            } else {
                format!("; ended {} session(s)", ended.len())
            }
        );
        if let Some(w) = &warning {
            log!("{w}", w = aside(w));
        }
        self.forget_folder(&w.path);
        // A worktree made later in the same folder is another one: it does not get this one's name.
        if self.hub.connected() {
            let d = self.clone();
            let top = w.path.clone();
            tokio::spawn(async move {
                d.name_worktree(&top, None).await;
            });
        }
        self.refresh_repos().await;
        // After the repositories without it: a screen asks worktree.check only about the worktrees no repository has.
        self.hub.send(DaemonToHub::WorktreeRemoved);
        let d = self.clone();
        tokio::spawn(async move { d.refresh_folders().await });
        Ok(CommandResult {
            ended: Some(ended),
            warning,
            ..result(true)
        })
    }

    /// Asks the Gasho server, which keeps the names of worktrees, to name the one whose top folder is `top` (or to
    /// take its name away).
    pub(crate) async fn name_worktree(&self, top: &str, name: Option<&str>) -> CommandResult {
        if !self.hub.connected() {
            return error(
                "Gasho サーバーにつながっていません。worktree の名前は Gasho サーバーに保存するので、つながってから試してください。",
            );
        }
        let request_id = random_uuid();
        let (tx, rx) = oneshot::channel();
        self.l().namings.lock().unwrap().insert(request_id.clone(), tx);
        self.hub.send(DaemonToHub::WorktreeName {
            name: name.map(String::from),
            path: top.into(),
            request_id: request_id.clone(),
        });
        match tokio::time::timeout(NAMING_WAIT, rx).await {
            Ok(Ok(r)) => r,
            _ => {
                self.l().namings.lock().unwrap().remove(&request_id);
                error(
                    "Gasho サーバーが答えませんでした。worktree の名前を保存できない古い版かもしれません（Gasho の「端末」の画面から更新できます）。",
                )
            }
        }
    }

    // ---- the control socket ----

    /// A request on the local control socket: done as the same command from the Gasho server is.
    pub async fn on_control(self: &Arc<Self>, req: Value) -> Value {
        let request_id = format!("control-{}", random_uuid());
        let s = |k: &str| req.get(k).and_then(Value::as_str).map(String::from);
        let flag = |k: &str| req.get(k) == Some(&Value::Bool(true));
        let op = s("op").unwrap_or_default();
        let answer = |r: CommandResult| serde_json::to_value(r).unwrap_or_else(|_| failure("could not answer"));
        match op.as_str() {
            "session.launch" => {
                let cwd = s("cwd").unwrap_or_default();
                log!("session.launch in {cwd} from the control socket");
                let (default_effort, default_model) = self.launch_defaults();
                let agent = match s("agent").as_deref() {
                    Some("codex") => Some(AgentKind::Codex),
                    Some("antigravity") => Some(AgentKind::Antigravity),
                    Some("qwen") => Some(AgentKind::Qwen),
                    Some("claude") => Some(AgentKind::Claude),
                    _ => None,
                };
                // The Gasho server's default effort level is Claude Code's: Codex goes on at its own without --effort.
                let effort = s("effort").or_else(|| {
                    default_effort
                        .filter(|_| agent != Some(AgentKind::Codex))
                        .as_ref()
                        .and_then(word)
                });
                // So is its default model.
                let model = s("model").or_else(|| {
                    default_model
                        .filter(|_| matches!(agent, None | Some(AgentKind::Claude)))
                        .as_ref()
                        .and_then(word)
                });
                answer(
                    self.launch_with_profile(
                        &cwd,
                        s("name").as_deref(),
                        if flag("trust") { Trust::Unseen } else { Trust::No },
                        agent,
                        flag("chrome"),
                        effort.as_deref(),
                        model.as_deref(),
                        s("launchedBy").as_deref(),
                        None,
                        s("account").as_deref(),
                        // Not the orchestration nor the browser tools: only the person's screen gives them
                        // (session.launch from the Gasho server), not a session that starts another.
                        StartOptions {
                            no_screen: flag("noScreen"),
                            tables: flag("tables"),
                            g2rusl: flag("g2rusl"),
                            ..StartOptions::default()
                        },
                        // Only an automation's run asks for it (daemon/automations.rs): parse_request keeps it out of
                        // the requests of `gasho-daemon session launch`.
                        s("reactionId").as_deref(),
                    )
                    .await,
                )
            }
            "session.fork" => {
                let id = s("sessionId").unwrap_or_default();
                let chrome = flag("chrome");
                log!(
                    "session.fork of {id}{} from the control socket",
                    if chrome { " with Claude in Chrome" } else { "" }
                );
                answer(self.fork(&id, s("name").as_deref(), chrome.then_some(true), None).await)
            }
            "session.input" => answer(
                self.input_from(
                    &request_id,
                    &s("sessionId").unwrap_or_default(),
                    &s("text").unwrap_or_default(),
                    Switches::default(),
                    Vec::new(),
                    InputFrom::Control,
                )
                .await,
            ),
            "session.rename" => answer(
                self.rename(
                    &s("sessionId").unwrap_or_default(),
                    &s("name").unwrap_or_default(),
                    &request_id,
                )
                .await,
            ),
            "session.wait" => {
                let id = s("sessionId").unwrap_or_default();
                match self.set_awaiting(&id, &s("for").unwrap_or_default(), &s("then").unwrap_or_default()) {
                    Ok(()) => json!({ "ok": true }),
                    Err(e) => failure(&e),
                }
            }
            "session.answer" => {
                let id = s("sessionId").unwrap_or_default();
                let answers: Option<Vec<String>> = req
                    .get("answers")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect());
                if answers.is_some() {
                    log!("session.answer of {id} from the control socket");
                }
                self.answer_from_control(&request_id, &id, s("id").as_deref(), answers.as_deref())
                    .await
            }
            "session.list" => json!({ "ok": true, "sessions": self.listed_now(flag("fresh")).await }),
            // `gasho-daemon session send --at`.
            "schedule.create" => answer(self.schedule_create(
                &s("sessionId").unwrap_or_default(),
                &s("text").unwrap_or_default(),
                req.get("sendAt").and_then(Value::as_i64).unwrap_or_default(),
                InputFrom::Control,
            )),
            "schedule.list" => json!({ "ok": true, "messages": self.scheduled_messages() }),
            "schedule.cancel" => answer(self.schedule_cancel(&s("id").unwrap_or_default())),
            "session.remove" => {
                let id = s("sessionId").unwrap_or_default();
                log!("session.remove of {id} from the control socket");
                answer(self.remove(&id).await)
            }
            "worktree.remove" => {
                let path = s("path").unwrap_or_default();
                let force = flag("force");
                log!(
                    "worktree.remove of {path}{} from the control socket",
                    if force { " (forced)" } else { "" }
                );
                self.control_remove_worktree(&path, force).await
            }
            "daemon.status" => self.control_status(),
            "direct.enable" | "direct.disable" | "direct.status" => self.control_direct(&op).await,
            crate::senju::tools::CALL_OP => self.screen_call(&req).await,
            crate::orchestration::CALL_OP => self.orchestration_call(&req).await,
            "daemon.update" => {
                let version = s("version").unwrap_or_default();
                log!("daemon.update to {version} from the control socket");
                answer(self.start_update(&version))
            }
            "worktree.name" => {
                self.control_name_worktree(&s("path").unwrap_or_default(), s("name").as_deref())
                    .await
            }
            o if o.starts_with("automation.") => self.on_automation_control(o, &req).await,
            o if o.starts_with("account.") => self.on_account_control(o, &req).await,
            _ => failure(&format!("unknown op: {op}")),
        }
    }

    /// worktree.remove from the control socket: as from Gasho's screen (no branch deleted, nothing counted as pushed but
    /// what a remote has), and the answer also names the worktree's folder and branch, and the sessions that ended.
    async fn control_remove_worktree(self: &Arc<Self>, dir: &str, force: bool) -> Value {
        let w = match removable_worktree(dir).await {
            Ok(w) => w,
            Err(e) => return failure(&e),
        };
        // Their names as they are before they end: once ended, they are gone from the lists.
        let mut names: HashMap<String, String> = self
            .managed()
            .all()
            .map(|m| (m.session_id.clone(), m.name.clone()))
            .collect();
        for i in self.state.lock().unwrap().tracked.values() {
            if let Some(n) = i.name.as_ref().filter(|n| !n.is_empty()) {
                names.insert(i.session_id.clone(), n.clone());
            }
        }
        for s in self
            .codex
            .sessions()
            .into_iter()
            .chain(self.antigravity.sessions())
            .chain(self.qwen.sessions())
            .chain(self.codex_acp.sessions())
        {
            if let Some(n) = s.name.filter(|n| !n.is_empty()) {
                names.insert(s.session_id, n);
            }
        }
        let r = self.remove_worktree(&w.path, None, force, &[]).await;
        let ended_sessions: Vec<Value> = r
            .ended
            .iter()
            .flatten()
            .map(|id| match names.get(id) {
                Some(n) => json!({ "sessionId": id, "name": n }),
                None => json!({ "sessionId": id }),
            })
            .collect();
        let mut v = serde_json::to_value(r).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.insert("path".into(), json!(w.path));
            if let Some(b) = &w.branch {
                o.insert("branch".into(), json!(b));
            }
            if !ended_sessions.is_empty() {
                o.insert("endedSessions".into(), Value::Array(ended_sessions));
            }
        }
        v
    }

    /// worktree.name from the control socket: names the worktree `dir` is in, by its top folder as the sidebar knows it
    /// (a folder outside any repository by itself), or takes its name away.
    async fn control_name_worktree(&self, dir: &str, name: Option<&str>) -> Value {
        if !Path::new(dir).is_absolute() {
            return failure("フォルダーを絶対パスで指定してください。");
        }
        let Ok(real) = gasho_os::fs::real_path_async(dir).await else {
            return failure(&format!("フォルダーがありません：{dir}"));
        };
        let top = match worktree_of(&real).await {
            Some(w) => w.path,
            None => real.to_string_lossy().into_owned(),
        };
        let r = self.name_worktree(&top, name).await;
        let ok = r.ok;
        let mut v = serde_json::to_value(r).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.insert("path".into(), json!(top));
            if let Some(n) = name.map(str::trim).filter(|n| ok && !n.is_empty()) {
                o.insert("name".into(), json!(n));
            }
        }
        v
    }

    /// The sessions of Codex as the Gasho server is told them: a parent by the id it has now (parent_now).
    pub fn codex_view(&self) -> Vec<SessionInfo> {
        let sessions = self.codex.sessions();
        let mg = self.managed();
        sessions
            .into_iter()
            .map(|mut i| {
                i.launched_by = i.launched_by.map(|lb| parent_now(&mg, &lb));
                // Each is sent once the thread's turn has ended, and starts a turn of its own.
                let attachments = self.attachments_of(&i.session_id);
                i.queued_inputs = Some(
                    self.codex
                        .waiting(&i.session_id)
                        .into_iter()
                        .filter_map(|q| Some(waiting_of(q.id?, &q.text, &attachments, true)))
                        .collect(),
                );
                i
            })
            .collect()
    }

    /// The model that a new session of `agent` starts with when none is chosen, when the person set one in Gasho.
    pub(crate) fn default_model(&self, agent: AgentKind) -> Option<String> {
        match agent {
            AgentKind::Claude => self.l().launch_defaults.lock().unwrap().1.clone().map(|m| m.0),
            _ => self.agent_default(agent)?.model,
        }
    }

    /// The default model and effort chosen in Gasho for the sessions of Codex, Antigravity or Qwen Code (agent.defaults).
    pub(crate) fn agent_default(&self, kind: AgentKind) -> Option<AgentDefault> {
        let d = self.l().agent_defaults.lock().unwrap();
        match kind {
            AgentKind::Codex => d.codex.clone(),
            AgentKind::Qwen => d.qwen.clone(),
            _ => d.antigravity.clone(),
        }
    }

    /// The sessions of Antigravity and Qwen Code as the Gasho server is told them: a parent by the id it has now
    /// (parent_now).
    pub fn antigravity_view(&self) -> Vec<SessionInfo> {
        let mut sessions = self.antigravity.sessions();
        sessions.extend(self.qwen.sessions());
        sessions.extend(self.codex_acp.sessions());
        let mg = self.managed();
        sessions
            .into_iter()
            .map(|mut i| {
                i.launched_by = i.launched_by.map(|lb| parent_now(&mg, &lb));
                i
            })
            .collect()
    }

    /// The sessions Gasho started, under the names `claude agents` (and so ListAgents) shows.
    pub fn control_sessions(&self) -> Vec<Value> {
        self.control_sessions_with(&HashMap::new())
    }

    /// What `session.list` answers (gasho-daemon session list and the commands that find a session by its name). A
    /// list that may be out of date (files_now) is read again first; with `fresh`, as every list was before
    /// 4rtofl/Gasho.Epic#917, also one that has what the caller has just changed (refresh_wait). Else the sessions'
    /// files say their names and states now, and `claude agents --json`, as heavy as Claude Code, is not run: an agent
    /// that runs `session list` every 2 s would run it 30 more times a minute.
    pub(crate) async fn listed_now(self: &Arc<Self>, fresh: bool) -> Vec<Value> {
        if fresh {
            self.refresh_wait().await;
            return self.control_sessions();
        }
        if !self.state.lock().unwrap().refreshed {
            // Just started: until the first refresh ends, the sessions are not tracked yet (first_refresh).
            let _ = tokio::time::timeout(crate::daemon::FIRST_REFRESH_WAIT, self.refresh_join()).await;
        }
        match self.files_now().await {
            Some(files) => self.control_sessions_with(&files),
            None => {
                self.refresh_join().await;
                self.control_sessions()
            }
        }
    }

    /// What the files (~/.claude/sessions/<pid>.json) of the sessions Gasho started and that are not hibernated say
    /// now: the state, and the name, which is taken only while `claude agents --json` listed the one the file had
    /// when it was last run and the file is still of the session that was listed (another process may have been given
    /// the PID of one that ended). None when what the last refresh found may be out of date: a refresh is asked for or
    /// runs, a session whose Claude Code runs is not tracked yet (it has just started), a file names a conversation
    /// that no refresh has followed yet (/clear), or the sessions folder is not watched (none of that is heard of).
    async fn files_now(&self) -> Option<HashMap<String, FileSays>> {
        let (tracked, named, followed) = {
            let s = self.state.lock().unwrap();
            if !s.watching || s.refresh_pending || s.refresh_running {
                return None;
            }
            let tracked: HashMap<String, (Option<Int>, Option<Int>)> = s
                .tracked
                .iter()
                .map(|(id, i)| (id.clone(), (i.pid, i.started_at)))
                .collect();
            (tracked, s.named_in_file.clone(), s.moved_listed.clone())
        };
        let awake: Vec<(String, Int)> = self
            .managed()
            .all()
            .filter(|m| m.hibernated.is_none())
            .map(|m| (m.session_id.clone(), m.pid))
            .collect();
        let mut files = HashMap::new();
        for (id, launched_pid) in awake {
            let Some((pid, started_at)) = tracked.get(&id).cloned() else {
                let runs = is_alive(launched_pid.0)
                    && read_registry(&self.cfg.claude_dir, launched_pid)
                        .await
                        .is_some_and(|r| r.session_id.as_deref() == Some(id.as_str()));
                if runs {
                    return None;
                }
                continue;
            };
            let Some(pid) = pid.filter(|p| p.0 != 0) else { continue };
            let Some(reg) = read_registry(&self.cfg.claude_dir, pid).await else {
                continue;
            };
            match reg.session_id.as_deref() {
                Some(named_id) if named_id == id => {}
                Some(other) if !other.is_empty() => {
                    if followed.contains(other) {
                        // Followed: another Claude Code's, or the one before the session went on under a new id.
                        continue;
                    }
                    // The refresh asked for now follows it (read_statuses would ask for one too).
                    self.state.lock().unwrap().moved.insert(id.clone(), other.to_string());
                    return None;
                }
                _ => continue,
            }
            if reg.started_at != started_at {
                continue;
            }
            let name = reg.name.clone().filter(|n| !n.is_empty() && named.contains(&id));
            let status = Some(session_status(None, Some(&reg))).filter(|s| *s != SessionStatus::Unknown);
            files.insert(id, FileSays { name, status });
        }
        Some(files)
    }

    /// control_sessions, with what the sessions' files say now (files_now) over what the last refresh found.
    fn control_sessions_with(&self, files: &HashMap<String, FileSays>) -> Vec<Value> {
        // Read first: the state is never locked while the sessions are.
        let tracked = self.state.lock().unwrap().tracked.clone();
        let now = tracked.values().cloned().map(|mut i| {
            if let Some(status) = files.get(&i.session_id).and_then(|f| f.status) {
                i.status = status;
            }
            i
        });
        let mut asked = self.requests_in(now.collect());
        let mg = self.managed();
        mg.all()
            .map(|m| {
                let info = tracked.get(&m.session_id).cloned();
                let file = files.get(&m.session_id);
                let listed = file
                    .and_then(|f| f.name.clone())
                    .or_else(|| info.as_ref().and_then(|i| i.name.clone()))
                    .filter(|n| !n.is_empty());
                let name = listed.unwrap_or_else(|| m.name.clone());
                let mut o = Map::new();
                o.insert("sessionId".into(), json!(m.session_id));
                if let Some(p) = m.previous_ids.as_ref().filter(|p| !p.is_empty()) {
                    o.insert("previousSessionIds".into(), json!(p));
                }
                o.insert("name".into(), json!(name));
                if name != m.name {
                    o.insert("gashoName".into(), json!(m.name));
                }
                o.insert("cwd".into(), json!(m.cwd));
                o.insert("agent".into(), json!("claude"));
                o.insert("terminal".into(), json!(m.terminal));
                if m.chrome {
                    o.insert("chrome".into(), json!(true));
                }
                if let Some(p) = m.profile() {
                    o.insert("profile".into(), json!(crate::chat::word_of(&p)));
                }
                if let Some(a) = &m.account {
                    o.insert("account".into(), json!(a));
                }
                if let Some(r) = &m.reaction_id {
                    o.insert("reactionId".into(), json!(r));
                }
                let status = file
                    .and_then(|f| f.status)
                    .or_else(|| info.map(|i| i.status))
                    .unwrap_or(SessionStatus::Unknown);
                o.insert(
                    "status".into(),
                    serde_json::to_value(status).unwrap_or(json!("unknown")),
                );
                let pending = mg.pending_inputs(&m.session_id);
                if pending > 0 {
                    o.insert("pendingInputs".into(), json!(pending));
                }
                if !Path::new(&m.cwd).exists() {
                    o.insert("cwdMissing".into(), json!(true));
                }
                if let Some(lb) = &m.launched_by {
                    o.insert("launchedBy".into(), json!(parent_now(&mg, lb).session_id));
                }
                if let Some(a) = self.awaiting_of(&m.session_id) {
                    o.insert("awaiting".into(), json!(a));
                }
                let requests = asked.remove(&m.session_id).unwrap_or_default();
                if let Some(a) = self.listed_asks(&m.session_id, &requests) {
                    o.insert("asks".into(), json!(a));
                }
                Value::Object(o)
            })
            .chain(
                self.codex
                    .sessions()
                    .into_iter()
                    .chain(self.antigravity.sessions())
                    .chain(self.qwen.sessions())
                    .chain(self.codex_acp.sessions())
                    .map(|s| {
                        let mut o = Map::new();
                        let name = s.name.clone().unwrap_or_else(|| {
                            Path::new(&s.cwd)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        });
                        o.insert("sessionId".into(), json!(s.session_id));
                        o.insert("name".into(), json!(name));
                        o.insert("cwd".into(), json!(s.cwd));
                        let agent = match s.agent {
                            Some(AgentKind::Antigravity) => "antigravity",
                            Some(AgentKind::Qwen) => "qwen",
                            _ => "codex",
                        };
                        o.insert("agent".into(), json!(agent));
                        o.insert(
                            "status".into(),
                            serde_json::to_value(s.status).unwrap_or(json!("unknown")),
                        );
                        if let Some(p) = s.pending_inputs {
                            o.insert("pendingInputs".into(), json!(p.0));
                        }
                        if !Path::new(&s.cwd).exists() {
                            o.insert("cwdMissing".into(), json!(true));
                        }
                        if let Some(lb) = &s.launched_by {
                            o.insert("launchedBy".into(), json!(parent_now(&mg, lb).session_id));
                        }
                        if let Some(p) = &s.profile {
                            o.insert("profile".into(), json!(crate::chat::word_of(p)));
                        }
                        if let Some(a) = self.awaiting_of(&s.session_id) {
                            o.insert("awaiting".into(), json!(a));
                        }
                        let requests = match self.acp_of(&s.session_id) {
                            Some(a) => a.asked(&s.session_id),
                            None => s.permission_requests.unwrap_or_default(),
                        };
                        if let Some(a) = self.listed_asks(&s.session_id, &requests) {
                            o.insert("asks".into(), json!(a));
                        }
                        Value::Object(o)
                    }),
            )
            .collect()
    }
}

/// The value of `--model` a session asked to start with a model (session.launch's `model`, launch.defaults') starts
/// with: one of the /model picker's five or another of Claude Code's (4rtofl/Gasho.Epic#1159), as `--model` takes it.
/// None for "default" (Claude Code's own), and for a value `--model` could not take.
pub(crate) fn launch_model(model: Option<SessionModel>) -> Option<String> {
    model
        .map(|m| m.0)
        .filter(|m| m != "default" && crate::model_catalog::is_value(m))
}

/// Where an input came from: Gasho's screen (through the Gasho server), at once or at the time picked there
/// (daemon/scheduled.rs); the control socket (`gasho-daemon session send`, `session launch --prompt`), which a model
/// working in a session can reach too; or a run of an automation (daemon/automations.rs). The text of the last two is
/// always a message for the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFrom {
    Screen,
    Scheduled,
    Control,
    Automation,
}

/// What an input asks to switch first (session.input's `model`, `effort`, `ultracode` and `fast`), and a model of Codex's and
/// its effort level (`agentModel`, `agentEffort`).
#[derive(Debug, Default)]
pub struct Switches {
    pub model: Option<SessionModel>,
    pub effort: Option<EffortLevel>,
    pub ultracode: Option<bool>,
    pub fast: Option<bool>,
    pub agent_model: Option<String>,
    pub agent_effort: Option<String>,
    /// 「回答を簡略化」 (session.input's `simplify`), for any agent: nothing to switch, only what it is told from this
    /// message on.
    pub simplify: Option<bool>,
    /// The Gassho mode (session.input's `gasshoMode`), likewise.
    pub gassho_mode: Option<bool>,
    /// Plan, the text as the session's goal, and whether the orchestration tools answer (session.input's `plan`, `goal`
    /// and `orchestration`), for any agent that has them.
    pub plan: Option<bool>,
    pub goal: bool,
    pub orchestration: Option<bool>,
}

/// An input waiting as the screen lists it (session-paging), if it is one of the person's that can be cancelled: one
/// asked for by a request, not gasho-daemon's own, and not the /rename that a new name types (the header shows that).
fn waiting_input(q: &QueuedInput, attachments: &Path) -> Option<WaitingInput> {
    if q.auto || is_rename(&q.text) {
        return None;
    }
    Some(waiting_of(q.id.clone()?, &q.text, attachments, !q.while_busy))
}

/// An input waiting as the screen lists it: by the request that asked for it (`id`), with its text, and the files sent
/// with it, the @paths of the session's folder of attachments (`attachments`) that the text ends with.
pub(crate) fn waiting_of(id: String, text: &str, attachments: &Path, next: bool) -> WaitingInput {
    let dir = format!("@{}/", attachments.display());
    let mut lines: Vec<&str> = text.trim_end().split('\n').collect();
    let mut files = Vec::new();
    while let Some(name) = lines.last().and_then(|l| l.strip_prefix(&dir)) {
        files.push(attachment_name(name));
        lines.pop();
    }
    files.reverse();
    WaitingInput {
        id,
        text: crate::turns::head(crate::js::trim(&lines.join("\n")), WAITING_TEXT),
        files: (!files.is_empty()).then_some(files),
        next,
    }
}

/// The name a file was sent under, from its name or path in a folder of attachments: "<stamp>-<n>-<name>"
/// (save_attachments).
pub(crate) fn attachment_name(path: &str) -> String {
    let name = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
    name.splitn(3, '-').nth(2).unwrap_or(name).to_string()
}

/// How much of an input waiting the screen is told.
pub(crate) const WAITING_TEXT: usize = 500;

impl Switches {
    /// The fields asked for that Claude Code is switched to by commands and keys of their own.
    fn fields(&self) -> Vec<SwitchField> {
        let mut f = Vec::new();
        if self.model.is_some() {
            f.push(SwitchField::Model);
        }
        if self.effort.is_some() {
            f.push(SwitchField::Effort);
        }
        if self.ultracode.is_some() {
            f.push(SwitchField::Ultracode);
        }
        if self.fast.is_some() {
            f.push(SwitchField::Fast);
        }
        if self.plan.is_some() {
            f.push(SwitchField::Plan);
        }
        f
    }
}

#[cfg(all(test, unix))]
mod tests;
