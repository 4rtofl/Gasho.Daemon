// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon (daemon.ts, the parts of 4rtofl/Gasho.Daemon#2 and #3): registers with the Gasho server, sends the
// sessions of this working server with what it has (capabilities, memory, registered repositories), and passes on
// Claude Code's hooks and status line reports. The sessions' conversations, tokens, files and git (#3) are in
// conversation.rs and reads.rs; the sessions Gasho starts are launch.rs's (#4), and those of Codex codex.rs's (#6).
// Typing while Claude works, permissions, questions and stopping (#15) are busy.rs's, answering.rs's and
// stopping.rs's; asleep.rs hibernates the sessions Gasho starts, brings them back, forks them and opens past
// conversations again, with the folders and repositories made from Gasho (#5). The plugins' daemon parts run in
// plugins.rs (#7). Updates from Gasho are self_update.rs's, and the trial of a version an update started is trial.rs's
// (#8).
mod accounts;
mod answering;
pub(crate) mod antigravity;
pub(crate) mod ask_copy;
pub(crate) mod automations;
pub(crate) mod awaiting;
mod browser;
pub(crate) mod busy;
pub(crate) mod codex;
pub(crate) mod conversation;
mod monitor;
mod orchestration;
pub(crate) mod pins;
pub(crate) mod plugin_work;
mod reactions;
mod reads;
mod reply_html;
mod said;
pub(crate) mod scheduled;
pub(crate) mod screen;
mod session_run;
mod sessions_sent;
pub(crate) mod starting;
mod stopped;
mod stopping;
mod tools;
mod trial;
pub(crate) mod wasm_parts;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gasho_protocol::{
    AgentInfo, AgentModel, AgentOperation, CommandResult, DaemonToHub, FolderRepo, GitHubRepo, HubToDaemon,
    InputFeature, Int, MachineAgents, MachineWire, RegisteredRepo, SessionInfo, SessionRepo, SessionStatus,
    SessionWire, SessionWireReposItem, SessionWorktree,
};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::codex_sessions::CodexSessions;
use crate::config::DaemonConfig;
use crate::git::{github_repo_of, nested_repos, worktree_of};
use crate::github::GitHubProxy;
use crate::hook_relay::HookRelay;
use crate::hooks::{
    Hold, OnReceived, Received, SocketError, hook_socket_of, start_hook_port, start_hook_socket, summarize_hook,
};
use crate::hub_client::{self, Hub, HubEvent};
use crate::launch::Launched;
use crate::log;
use crate::machine::{self, ClaudeInfo, Models};
use crate::managed::is_alive;
use crate::orchestration::profiles::Guide;
use crate::plugins::{PluginOptions, PluginRunner};
use crate::repos::{RegisteredRepos, folders_repos, launchable_folders};
use crate::self_update::{UpdateSetup, Updater};
use crate::sessions::{
    AgentRow, RegistryInfo, may_change_state, may_start_or_end, rc_mode_of, read_registry, session_status,
    waiting_for_of,
};
use crate::statusline::status_line_of;
use crate::util::{home_dir, is_inside, now_ms};
use crate::wasm_plugins::VIEW_WAIT;
use conversation::{Reading, claude_state, registry_state};

/// The sessions one read of the states or of the screens is for: None for all of them.
pub(crate) type Only = Option<HashSet<String>>;

/// Adds `only` to what the next read is asked for (`due`; None: nothing yet). A read for all of them takes in the
/// sessions asked for meanwhile.
fn ask_for(due: &mut Option<Only>, only: Option<&HashSet<String>>) {
    match (due.as_mut(), only) {
        (Some(None), _) => {}
        (Some(Some(ids)), Some(more)) => ids.extend(more.iter().cloned()),
        (None, Some(more)) => *due = Some(Some(more.clone())),
        (_, None) => *due = Some(None),
    }
}

/// Whether a read for `only` reads the session `id`.
pub(crate) fn reads(only: Option<&HashSet<String>>, id: &str) -> bool {
    only.is_none_or(|ids| ids.contains(id))
}

/// The version of this gasho-daemon, which the Gasho server is told: 1.y.z (the TypeScript one is 0.y.z; this one does
/// what 4rtofl/Gasho.Legacy 91a86d8's does). It is also the version of the release (scripts/pack.ts reads it here, and
/// the release writes it here): an update checks that the installed gasho-daemon says the version it asked for.
pub const DAEMON_VERSION: &str = "1.27.2";

const GITHUB_CACHE: Duration = Duration::from_secs(5 * 60);
const REPOS_CACHE: Duration = Duration::from_secs(60);
const FOLDERS_REFRESH: Duration = Duration::from_secs(5 * 60);
/// How often Claude Code and Codex are looked at again.
const AGENTS_REFRESH: Duration = Duration::from_secs(5 * 60);
const MEMORY_REFRESH: Duration = Duration::from_secs(15);
const REGISTERED_REFRESH: Duration = Duration::from_secs(10);
/// Status line reports come in bursts: the sessions are sent once for those that come within this time.
const EMIT_DELAY: Duration = Duration::from_millis(500);
/// While Claude works, its tokens are counted again at every refresh and change nearly every time: a list in which only
/// they changed waits until this long after the last one sent (with the 3 s refresh, the screen has them within 45 s).
const TOKENS_EVERY: Duration = Duration::from_secs(40);
/// After a hook or a change in Claude Code's sessions folder, the states are read again this soon.
const STATUS_READ_DELAY: Duration = Duration::from_millis(100);
/// How often `claude agents --json` is read while Claude Code's sessions folder is watched: a session that starts or
/// ends is seen there. The states are read again in between, every poll interval (see `read_states`).
const LIST_WHILE_WATCHED: Duration = Duration::from_secs(10);
/// A session that `claude agents` leaves out while its Claude Code still runs it is taken as gone once it has been left
/// out this many refreshes in a row, and for this long: the list has come back empty while every session ran on
/// (4rtofl/Gasho.Epic#34), and a refresh follows each hook, so the count alone can pass in a second.
const UNLISTED_REFRESHES: u32 = 3;
const UNLISTED_FOR: Duration = Duration::from_secs(10);
/// How long what is read of a session not known yet waits for the first refresh (see first_refresh). The Gasho server
/// gives up on an answer after 15 s (requestTimeout in 4rtofl/Gasho.Hub's relay.go); the rest is for reading the
/// answer. A first refresh that takes longer (`claude agents` alone took 21 to 27 s on a busy Mac) still ends in
/// "not found".
pub(crate) const FIRST_REFRESH_WAIT: Duration = Duration::from_secs(10);

const INPUT_FEATURES: [InputFeature; 10] = [
    InputFeature::Model,
    InputFeature::Effort,
    InputFeature::Ultracode,
    InputFeature::Fast,
    InputFeature::Files,
    InputFeature::Simplify,
    InputFeature::GasshoMode,
    InputFeature::Plan,
    InputFeature::Goal,
    InputFeature::Orchestration,
];
const CLAUDE_OPERATIONS: [AgentOperation; 14] = [
    AgentOperation::Model,
    AgentOperation::Effort,
    AgentOperation::Ultracode,
    AgentOperation::Fast,
    AgentOperation::Files,
    AgentOperation::Fork,
    AgentOperation::Background,
    AgentOperation::Skills,
    AgentOperation::Shell,
    AgentOperation::Simplify,
    AgentOperation::GasshoMode,
    AgentOperation::Plan,
    AgentOperation::Goal,
    AgentOperation::Orchestration,
];
/// What a session of Codex can do from Gasho: files sent with an input, "/" offers its skills (and compacting it), "!"
/// runs a command, it can be forked, the work it runs in the background is shown, and it can be told to simplify its
/// replies, put in the Gassho mode, put in Plan, given a goal and given the orchestration tools.
const CODEX_OPERATIONS: [AgentOperation; 10] = [
    AgentOperation::Files,
    AgentOperation::Skills,
    AgentOperation::Shell,
    AgentOperation::Fork,
    AgentOperation::Background,
    AgentOperation::Simplify,
    AgentOperation::GasshoMode,
    AgentOperation::Plan,
    AgentOperation::Goal,
    AgentOperation::Orchestration,
];

/// What a session of Codex can do: CODEX_OPERATIONS, and switch the model, the effort level and Fast, once Codex has
/// listed its models.
fn codex_operations(models: Option<&[AgentModel]>) -> Vec<AgentOperation> {
    let models = models.unwrap_or_default();
    let mut ops = CODEX_OPERATIONS.to_vec();
    if !models.is_empty() {
        ops.push(AgentOperation::Model);
    }
    if models.iter().any(|m| !m.efforts.is_empty()) {
        ops.push(AgentOperation::Effort);
    }
    if models.iter().any(|m| m.fast == Some(true)) {
        ops.push(AgentOperation::Fast);
    }
    ops
}

/// The answer to what this version cannot do yet.
pub const NOT_YET: &str = "Rust 版の gasho-daemon では、まだできません。";

/// The daemon `run` started, for the signals that end it (see `quit`).
pub static RUNNING: std::sync::OnceLock<std::sync::Weak<Daemon>> = std::sync::OnceLock::new();

/// A cached answer about a folder, and when it was found.
type Cache<T> = HashMap<String, (Instant, T)>;

#[derive(Default)]
pub struct State {
    pub tracked: IndexMap<String, SessionInfo>,
    /// What was sent of the sessions on this connection (sessions_sent.rs).
    sent: sessions_sent::SentSessions,
    /// Whether a refresh has ended since the start. Until then no sessions are sent: the list would be empty, and the
    /// Gasho server would drop the sessions it kept from before the restart.
    pub(crate) refreshed: bool,
    github: Cache<Option<GitHubRepo>>,
    repos: Cache<Option<Vec<SessionRepo>>>,
    worktrees: Cache<Option<SessionWorktree>>,
    pub can_launch: bool,
    pub(crate) claude: Option<ClaudeInfo>,
    codex: Option<AgentInfo>,
    antigravity: Option<AgentInfo>,
    qwen: Option<AgentInfo>,
    folders: Vec<String>,
    folder_repos: Vec<FolderRepo>,
    registered_repos: Vec<RegisteredRepo>,
    /// Which read (repos_read) gave `registered_repos`.
    registered_repos_read: u64,
    repos_sent: String,
    pub(crate) models: Option<Models>,
    emit_pending: bool,
    pub(crate) refresh_pending: bool,
    states_pending: bool,
    /// A refresh runs (see start_refreshing).
    pub(crate) refresh_running: bool,
    /// What the next read of the states is for (see `schedule_states`), once one is asked for.
    states_due: Option<Only>,
    /// What the next read of the screens is for, once one is asked for.
    screens_due: Option<Only>,
    /// The sessions that Claude Code's files name in place of the tracked ones, by the tracked one (see
    /// `read_statuses`).
    pub(crate) moved: HashMap<String, String>,
    /// The sessions of `moved` (those named in place) that the last refresh to end had found before it read
    /// `claude agents`: it has followed them.
    pub(crate) moved_listed: HashSet<String>,
    /// The callers waiting for the refresh that runs next (see refresh_wait).
    refresh_waiters: Vec<oneshot::Sender<()>>,
    /// The callers waiting for the refresh that runs now to end (see refresh_join).
    refresh_joiners: Vec<oneshot::Sender<()>>,
    /// The sessions folder is watched: a state written, a session started or ended, is heard of (see watch_sessions).
    pub(crate) watching: bool,
    /// The tracked sessions whose file (~/.claude/sessions/<pid>.json) had the name `claude agents --json` listed, the
    /// last time it listed them: `session.list` takes their names from their files (see Daemon::listed_now).
    pub(crate) named_in_file: HashSet<String>,
    /// The tracked sessions `claude agents` leaves out while their Claude Code still runs them: in how many refreshes
    /// in a row, and since when (see `kept_unlisted`).
    pub(crate) unlisted: HashMap<String, (u32, Instant)>,
    /// How many rows `claude agents` printed last.
    listed: usize,
    /// Whether the last refresh to end had read them, or there is no Claude Code here to have any: else what is tracked
    /// is older, or nothing yet.
    pub(crate) listed_last: bool,
    /// The callers waiting for the first refresh to end (see first_refresh).
    first_refresh_waiters: Vec<oneshot::Sender<()>>,
}

pub struct Daemon {
    pub cfg: DaemonConfig,
    pub hub: Hub,
    pub state: Mutex<State>,
    /// The sessions Gasho starts (launch.rs).
    pub launched: Launched,
    pub(crate) registered: tokio::sync::Mutex<RegisteredRepos>,
    refresh_now: Notify,
    /// Asks for the states to be read again (see `read_states`), and then the screens.
    states_now: Notify,
    screens_now: Notify,
    /// Taken while the screens of the sessions Gasho started are read: a read that began earlier must not leave what
    /// it saw over what a later one did.
    screens: tokio::sync::Mutex<()>,
    /// Count the reads that may overtake each other: a read that a later one overtook is not sent.
    claude_read: AtomicU64,
    codex_read: AtomicU64,
    agy_read: AtomicU64,
    qwen_read: AtomicU64,
    folder_repos_read: AtomicU64,
    repos_read: AtomicU64,
    /// A periodic read of the registered repositories is running (the next one is skipped until it ends).
    repos_periodic: AtomicBool,
    /// The daemon parts of plugins (plugins.rs).
    plugins: Arc<PluginRunner>,
    /// Passes the hooks on to the Gasho server, a Stop with what the plugins say of it.
    hook_relay: Arc<HookRelay>,
    /// The copies of sessions that are asked once (ask_copy.rs, 4rtofl/Gasho.Daemon#461).
    ask_copies: Arc<ask_copy::AskCopies>,
    /// The conversations, the tokens and the plan's usage (#3).
    reading: Reading,
    /// The hooks held, and what typing while Claude works, switching and answering need (#15).
    pub(crate) busy: busy::Busy,
    /// The sessions of Codex that Gasho started (#6).
    pub codex: Arc<CodexSessions>,
    /// The sessions of Antigravity that Gasho started (#97).
    pub antigravity: Arc<crate::antigravity::AgySessions>,
    /// The sessions of Qwen Code that Gasho started (4rtofl/Gasho.Daemon#235).
    pub qwen: Arc<crate::antigravity::AgySessions>,
    /// The sessions of Codex that run over codex-acp (4rtofl/Gasho.Daemon#346): those started while the setting
    /// codex-acp is on and codex-acp is found. The others stay with Codex's app-server (`codex`).
    pub codex_acp: Arc<crate::antigravity::AgySessions>,
    /// Updates of gasho-daemon from Gasho (#8): set by `run`, as it was installed. Without it, as from a clone: Gasho
    /// cannot update it.
    pub(crate) updater: std::sync::OnceLock<Arc<Updater>>,
    /// The machine it runs on, as the Gasho server is told (4rtofl/Gasho.Daemon#641): set by `run`, which makes the
    /// machine's mark when there is none. Without it, as in the tests, nothing is told of it.
    host: std::sync::OnceLock<gasho_protocol::MachineHost>,
    /// Where gasho-daemon could not listen for the hooks, once `start_hooks` has tried.
    hooks_failed: std::sync::OnceLock<HooksFailed>,
    /// gasho-daemon has begun to end (`quit`).
    exiting: AtomicBool,
    /// The login shells of the sessions' folders, in the browsers' terminals (shells.rs, #100).
    pub(crate) shells: Arc<crate::shells::Shells>,
    pub(crate) browsers: Arc<crate::browser::Browsers>,
    /// The HTML in the sessions' replies (reply_html.rs, 4rtofl/Gasho.Epic#1787).
    pub(crate) reply_htmls: Arc<crate::reply_html::ReplyHtmls>,
    /// The accounts of Claude Code and Codex saved on this working server, and their default (accounts.rs, #132).
    pub(crate) accounts: Arc<crate::accounts::Accounts>,
    /// The installations of the agents, Git and the GitHub CLI asked for from Gasho (daemon/tools.rs).
    pub(crate) tools: tools::Tools,
    /// The hardware monitor (monitor.rs).
    monitor: monitor::Monitor,
    /// What github.refs read of GitHub's issues and pull requests, kept a while (github_refs.rs).
    github_refs: crate::github_refs::GitHubRefs,
    /// Resolves bare `#number` references from conversation context using Haiku (github_ref_resolve.rs).
    github_ref_resolver: crate::github_ref_resolve::GitHubRefResolver,
    /// What the sessions wait for before they go on by themselves (awaiting.rs).
    awaiting: awaiting::Awaiting,
    /// The automations that start sessions on GitHub's events (automations.rs, 4rtofl/Gasho.Epic#251).
    pub(crate) automations: automations::Automations,
    /// The screen tools of the sessions: the Senjus, the grants and the sessions' keys (screen.rs).
    pub(crate) screen: screen::ScreenTools,
    /// The subtasks being started for the sessions that give them (orchestration/delegate.rs).
    subtasks: orchestration::delegate::Subtasks,
    /// What the subtasks' sessions were given, and what is done about those that stopped at a usage limit
    /// (orchestration/reroute.rs).
    reroutes: orchestration::reroute::Reroutes,
    /// What the person is asked about the sessions that give subtasks and are under a usage limit
    /// (orchestration/handoff.rs).
    handoffs: orchestration::handoff::Handoffs,
    /// The subtasks that wait for the person to trust their folders (orchestration/trust.rs).
    trusts: orchestration::trust::Trusts,
    /// What is known of the usage limits of the agents' plans (orchestration/limits.rs).
    limits: orchestration::limits::KnownLimits,
    /// What the orchestration tools go by (orchestration/profiles.rs).
    guide: Mutex<Arc<Guide>>,
    /// The direct way, when it is not connected to a Gasho server (direct.rs).
    direct: std::sync::OnceLock<Arc<crate::direct::Direct>>,
    /// Itself, for what starts work of its own from a borrow of it (orchestration/mark.rs).
    me: Arc<std::sync::OnceLock<std::sync::Weak<Daemon>>>,
}

/// What kept gasho-daemon from listening for the hooks: on its hook socket, and on its port.
#[derive(Default)]
struct HooksFailed {
    socket: Option<String>,
    port: Option<String>,
}

/// A value of a field that `tracked` keeps as found in the folder (see `Daemon::cached`).
fn fresh<T: Clone>(cache: &Cache<T>, key: &str, max: Duration) -> Option<T> {
    cache
        .get(key)
        .filter(|(at, _)| at.elapsed() < max)
        .map(|(_, v)| v.clone())
}

/// A session's state from its file, else from the list's `row`.
fn apply_status(info: &mut SessionInfo, row: Option<&AgentRow>, reg: Option<&RegistryInfo>) {
    info.status = session_status(row, reg);
    info.waiting_for = waiting_for_of(row, reg);
}

/// A session as `refresh` first tracks it, for the tests of other modules.
#[cfg(test)]
pub(crate) fn new_session_for_tests(session_id: &str, cwd: &str) -> SessionInfo {
    new_session(&AgentRow {
        session_id: Some(session_id.into()),
        cwd: Some(cwd.into()),
        ..AgentRow::default()
    })
}

pub(crate) fn new_session(row: &AgentRow) -> SessionInfo {
    SessionInfo {
        account: None,
        agent: None,
        agent_effort: None,
        background: None,
        bridge_session_id: None,
        browser: None,
        codex_limits: None,
        context: None,
        cost_usd: None,
        cwd: row.cwd.clone().unwrap_or_default(),
        effort: None,
        git_branch: None,
        github: None,
        hibernation: None,
        automation_id: None,
        reaction_id: None,
        kind: None,
        last_activity_at: None,
        launched_by: None,
        limits: None,
        managed: None,
        model: None,
        name: None,
        orchestration: None,
        pending_inputs: None,
        permission_requests: None,
        queued_inputs: None,
        pid: None,
        plan: None,
        pr_links: Vec::new(),
        previous_session_ids: None,
        profile: None,
        rc_mode: gasho_protocol::RcMode::None,
        repos: None,
        rerouted: None,
        subtask: None,
        handoff: None,
        trust_requests: None,
        resume_error: None,
        session_id: row.session_id.clone().unwrap_or_default(),
        simplify: None,
        started_at: None,
        status: SessionStatus::Unknown,
        title: None,
        token_hours: None,
        terminal: None,
        tokens: None,
        ultracode: None,
        fast: None,
        cvp: None,
        waiting_for: None,
        awaiting: None,
        pinned: None,
        screen_grants: None,
        work: None,
        worktree: None,
    }
}

fn failed(error: &str) -> CommandResult {
    CommandResult {
        account: None,
        automation_id: None,
        automation_runs: None,
        changes: None,
        cloneable: None,
        github_error: None,
        github_refs: None,
        resolved_git_hub_refs: None,
        gone: None,
        conflict: None,
        ended: None,
        error: Some(error.to_string()),
        heading_id: None,
        history: None,
        in_use: None,
        login: None,
        stopped_turns: None,
        needs_trust: None,
        ok: false,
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

impl Daemon {
    /// A daemon with what it keeps of the sessions Gasho starts (`launched`), and the connection to the Gasho server.
    pub fn new(cfg: DaemonConfig, launched: Launched, hub: Hub) -> Arc<Daemon> {
        let registered = RegisteredRepos::new(cfg.state_dir.join("repos.json"));
        let reading = Reading::new(&cfg);
        let cfg_state_dir = cfg.state_dir.clone();
        let ask_copies = Arc::new(ask_copy::AskCopies::new(&cfg.plugin_data_dir));
        reading.token_days.lock().unwrap().load();
        // The plugins reach the daemon (its sessions and folders) once it is made.
        let me = Arc::new(std::sync::OnceLock::new());
        let (plugins, hook_relay) = plugin_parts(&cfg, &hub, &me);
        let accounts = crate::accounts::Accounts::load(crate::accounts::AccountsOptions {
            state_dir: cfg.accounts_state_dir(),
            claude_home: cfg.claude_dir.clone(),
            // The mocks' "home" (mock_agents.rs) is not the person's: its .claude.json is in its folder.
            claude_json: if cfg.mock_home.is_some() {
                cfg.claude_dir.join(".claude.json")
            } else {
                home_dir().join(".claude.json")
            },
            codex_home: cfg.codex_home.clone(),
            agy_home: cfg.agy_home.clone(),
            claude_bin: cfg.claude_bin.clone(),
            codex_bin: cfg.codex_bin.clone(),
            agy_bin: cfg.agy_bin.clone(),
            codex_acp: Some(crate::daemon::antigravity::accounts_codex_acp(&cfg)),
            changed: {
                let me = me.clone();
                Arc::new(move || {
                    if let Some(d) = me.get().and_then(std::sync::Weak::upgrade) {
                        d.emit_capabilities();
                    }
                })
            },
        });
        let codex = codex::codex_parts(
            &cfg,
            &accounts,
            &hub,
            launched.terminals.clone(),
            launched.plugin_dir.as_deref(),
            launched.mcp_program.as_deref(),
            &me,
        );
        let antigravity = antigravity::acp_parts(
            &crate::antigravity::ANTIGRAVITY,
            &cfg,
            &hub,
            launched.terminals.clone(),
            launched.plugin_dir.as_deref(),
            launched.mcp_program.as_deref(),
            &me,
        );
        let qwen = antigravity::acp_parts(
            &crate::antigravity::QWEN,
            &cfg,
            &hub,
            launched.terminals.clone(),
            launched.plugin_dir.as_deref(),
            launched.mcp_program.as_deref(),
            &me,
        );
        let codex_acp = antigravity::acp_parts(
            &crate::codex_acp::CODEX,
            &cfg,
            &hub,
            launched.terminals.clone(),
            launched.plugin_dir.as_deref(),
            launched.mcp_program.as_deref(),
            &me,
        );
        let shells = crate::shells::Shells::new(
            cfg.state_dir.join("shells"),
            crate::managed::own_clean_env(),
            crate::terminal::native_host(),
            !cfg!(test),
            {
                let hub = hub.clone();
                Arc::new(move |m| hub.send(m))
            },
            {
                let hub = hub.clone();
                Arc::new(move || hub.pending())
            },
        );
        let browsers = browser::browsers(&cfg, &hub, &me);
        let reply_htmls = reply_html::reply_htmls(&cfg, &hub);
        // An older gasho-daemon kept the release channel the Gasho server said there; there is none now.
        trial::forget_channel(&cfg.state_dir);
        let automations = automations::Automations::load(&cfg.automations_state_dir());
        let github_ref_resolver = crate::github_ref_resolve::GitHubRefResolver::new(
            cfg.state_dir.join("github-ref-resolutions"),
            cfg.plugin_data_dir.join("_ref_resolve"),
        );
        let mocked = cfg.mock_home.is_some();
        let d = Arc::new(Daemon {
            codex,
            antigravity,
            qwen,
            codex_acp,
            plugins,
            hook_relay,
            hub,
            cfg,
            ask_copies,
            state: Mutex::new(State::default()),
            launched,
            reading,
            busy: busy::Busy::default(),
            registered: tokio::sync::Mutex::new(registered),
            refresh_now: Notify::new(),
            states_now: Notify::new(),
            screens_now: Notify::new(),
            screens: tokio::sync::Mutex::new(()),
            claude_read: AtomicU64::new(0),
            codex_read: AtomicU64::new(0),
            agy_read: AtomicU64::new(0),
            qwen_read: AtomicU64::new(0),
            folder_repos_read: AtomicU64::new(0),
            repos_read: AtomicU64::new(0),
            repos_periodic: AtomicBool::new(false),
            updater: std::sync::OnceLock::new(),
            host: std::sync::OnceLock::new(),
            hooks_failed: std::sync::OnceLock::new(),
            exiting: AtomicBool::new(false),
            shells,
            browsers,
            reply_htmls,
            accounts,
            tools: tools::Tools::default(),
            monitor: monitor::Monitor::new(mocked),
            github_refs: crate::github_refs::GitHubRefs::default(),
            github_ref_resolver,
            awaiting: awaiting::Awaiting::default(),
            automations,
            screen: screen::ScreenTools::new(&cfg_state_dir),
            subtasks: orchestration::delegate::Subtasks::default(),
            reroutes: orchestration::reroute::Reroutes::new(&cfg_state_dir),
            handoffs: orchestration::handoff::Handoffs::new(&cfg_state_dir),
            trusts: orchestration::trust::Trusts::new(&cfg_state_dir),
            limits: orchestration::limits::KnownLimits::default(),
            guide: Mutex::default(),
            direct: std::sync::OnceLock::new(),
            me: me.clone(),
        });
        let _ = me.set(Arc::downgrade(&d));
        d
    }

    /// Runs the daemon until it is stopped (`quit`). Returns only when it could not start: with the exit code.
    pub async fn run(cfg: DaemonConfig, launched: Launched, update: UpdateSetup) -> i32 {
        if cfg.direct {
            log!("machine {}, without a Gasho server", cfg.machine_id);
        } else {
            log!("machine {}, Gasho server {}", cfg.machine_id, cfg.hub_url);
        }
        let server = crate::config::server_url(&cfg.hub_url).unwrap_or_default();
        if let Some(notice) = crate::config::http_notice(&server) {
            log!("{notice}");
        }
        if cfg.hook_secret.is_none() {
            log!("GASHO_HOOK_SECRET is not set; hook requests are accepted without a secret");
        }
        let (events_tx, mut events) = mpsc::unbounded_channel();
        let hello = DaemonToHub::Hello {
            machine_id: cfg.machine_id.clone(),
            token: cfg.token.clone(),
            daemon_version: DAEMON_VERSION.to_string(),
        };
        let can_launch = machine::terminal_works();
        if !can_launch {
            log!("no pseudo-terminal on this machine; sessions cannot be started from Gasho");
        }
        let models = machine::read_models(&cfg.state_dir).await;
        // It connects below, once the folders and the repositories have been read (as daemon.ts does).
        let (hub, connector) = hub_client::new();
        let url = cfg.hub_url.clone();
        let follow = cfg.server.clone().map(|server| {
            let machine_id = cfg.machine_id.clone();
            hub_client::Follow {
                server,
                moved: Box::new(move |server: &str| {
                    let file = crate::config::credentials_path();
                    match crate::config::move_server(&file, &machine_id, server) {
                        Ok(()) => log!("{}: the Gasho server is now {server}", file.display()),
                        Err(e) => log!("could not write the Gasho server's new URL: {e}"),
                    }
                }),
            }
        });
        let d = Daemon::new(cfg, launched, hub);
        let _ = RUNNING.set(Arc::downgrade(&d));
        let host = gasho_machine::host();
        if host.mark.is_none() {
            log!("the mark of this machine could not be kept: a screen does not show it as one with its Senju");
        }
        let _ = d.host.set(host);
        d.start_updates(update);
        // On trial (just started by an update): a failure from here on is recorded for the version before (trial.rs).
        let on_trial = d.begin_trial();
        {
            let mut s = d.state.lock().unwrap();
            s.can_launch = can_launch;
            s.models = models;
        }
        d.load_managed().await;
        d.start_scheduled();
        // The first clean-up follows the first refresh that succeeds.
        every(&d, crate::claude_tmp::CLAUDE_TMP_SWEEP, |d| async move {
            if d.launched.sessions_read.load(Ordering::SeqCst) {
                d.sweep_claude_tmp().await;
            }
        });

        d.refresh_folders().await;
        every(&d, FOLDERS_REFRESH, |d| async move { d.refresh_folders().await });
        every(&d, browser::BROWSERS_SWEEP, |d| async move { d.sweep_browsers().await });
        every(
            &d,
            browser::BROWSERS_SWEEP,
            |d| async move { d.sweep_reply_htmls().await },
        );
        d.registered.lock().await.load().await;
        d.refresh_repos().await;
        every(&d, REGISTERED_REFRESH, |d| async move {
            d.refresh_repos_periodic().await;
        });
        // Not waited for: the capabilities are sent again once it is known.
        spawn(&d, |d| async move { d.refresh_claude().await });
        spawn(&d, |d| async move { d.refresh_codex().await });
        spawn(&d, |d| async move { d.refresh_antigravity(false).await });
        spawn(&d, |d| async move { d.refresh_qwen().await });
        every(&d, AGENTS_REFRESH, |d| async move {
            tokio::join!(
                d.refresh_claude(),
                d.refresh_codex(),
                d.refresh_antigravity(false),
                d.refresh_qwen()
            );
        });
        d.start_codex().await;
        d.start_antigravity().await;
        // After the sessions of Codex kept are loaded: their attachments stay.
        d.prune_attachments();

        if d.cfg.direct {
            let _ = d
                .direct
                .set(crate::direct::Direct::start(&d, connector, events_tx).await);
        } else {
            hub_client::connect(connector, url, hello, events_tx, follow);
        }
        tokio::spawn(crate::direct::wait_for_children());
        d.tell_memory();
        every(&d, automations::AUTOMATIONS_EVERY, |d| async move {
            d.look_at_automations().await
        });
        every(&d, automations::AUTOMATIONS_EVERY, |d| async move {
            d.look_at_stops().await
        });

        if let Err(e) = d.start_hooks().await {
            log!("cannot start: {e}");
            return d.failed_to_start(&e);
        }
        // After the hooks: no other gasho-daemon runs with this state folder.
        spawn(&d, |d| async move { d.sweep_copies().await });
        d.start_control().await;
        d.start_refreshing();
        let watcher = d.watch_sessions();
        d.state.lock().unwrap().watching = watcher.is_some();
        let poll = Duration::from_millis(d.cfg.poll_interval_ms);
        let list_every = if watcher.is_some() {
            poll.max(LIST_WHILE_WATCHED)
        } else {
            poll
        };
        every(&d, list_every, |d| async move { d.refresh_now.notify_one() });
        if list_every > poll {
            every(&d, poll, |d| async move { d.read_states_soon(None) });
        }
        every(&d, Duration::from_secs(1), |d| async move { d.poll_tails().await });
        if d.cfg.hibernate_after_ms.is_some() {
            every(&d, crate::asleep::HIBERNATE_CHECK, |d| async move {
                d.hibernate_idle().await
            });
        }
        d.refresh_now.notify_one();
        d.wake_interrupted();
        d.trial_started(on_trial);
        d.start_merging();

        // Stopped by the service manager, kill or Ctrl+C: main.rs's signal task ends it (`quit`).
        let code = loop {
            match events.recv().await {
                Some(HubEvent::Ready) => d.on_ready(),
                Some(HubEvent::Message(m)) => d.on_hub_message(*m),
                Some(HubEvent::Rejected(reason)) => {
                    log!(
                        "the Gasho server rejected this machine ({reason}). Its registration was revoked or is unknown;"
                    );
                    log!("register again: gasho-daemon register --server <url> --code <code>");
                    // Not this version's failure: the version before would be rejected all the same.
                    if let Some(u) = d.updater.get() {
                        u.stopped_on_trial();
                    }
                    break 1;
                }
                None => break 0,
            }
        };
        d.quit(code).await;
        code
    }

    /// The socket the hooks arrive on (hooks.rs).
    pub(crate) fn hook_socket(&self) -> PathBuf {
        hook_socket_of(&self.cfg.state_dir, self.cfg.hook_port)
    }

    /// Listens for the hooks and the status lines: on the hook socket, and on the port for the sessions a version before
    /// the socket started. Without either, gasho-daemon goes on: it says so in the log and in daemon.status, which
    /// doctor reads, and a version on trial is not confirmed without its socket (trial.rs). Err: another gasho-daemon
    /// runs with this state folder.
    pub(crate) async fn start_hooks(self: &Arc<Self>) -> Result<(), String> {
        let on: OnReceived = {
            let d = self.clone();
            Arc::new(move |r| match r {
                Received::Hook(p) => {
                    // Held first, then passed on, as hooks.ts does.
                    let hold = d.hold_hook(&p);
                    d.on_hook(&p);
                    hold
                }
                Received::StatusLine(p) => {
                    d.apply_status_line(&p);
                    None
                }
                Received::Prompt(p) => d.told_with_prompt(&p).map(Hold::answered),
            })
        };
        let another = |file: &Path| format!("another gasho-daemon answers on {}", file.display());
        let (socket, port) = (self.hook_socket(), self.cfg.hook_port);
        let mut failed = HooksFailed::default();
        match start_hook_socket(&socket, self.cfg.hook_secret.clone(), on.clone()).await {
            Ok(()) => {}
            Err(SocketError::Taken) => return Err(another(&socket)),
            Err(SocketError::Other(e)) => {
                log!("no hook will arrive: cannot listen on {}: {e}", socket.display());
                failed.socket = Some(e);
            }
        }
        if let Err(e) = start_hook_port(port, self.cfg.hook_secret.clone(), on).await {
            // One from before the hook socket has the port, and this state folder's control socket.
            let control = crate::control::control_socket_of(&self.cfg.state_dir);
            if gasho_os::ipc::LocalStream::connect(&control).await.is_ok() {
                return Err(another(&control));
            }
            log!(
                "cannot listen on 127.0.0.1:{port}: {e}; the questions and the status lines of the sessions an older gasho-daemon started do not arrive, the other hooks do"
            );
            failed.port = Some(e.to_string());
        }
        // The relays go to the socket. Not before it is sure that no other gasho-daemon runs with this state folder: one
        // from before the socket takes only the HTTP hooks.
        if failed.socket.is_none() {
            self.replace_http_hooks().await;
        }
        let _ = self.hooks_failed.set(failed);
        Ok(())
    }

    /// Makes the HTTP hooks an older "hooks install" wrote into Claude Code's settings the ones that reach the hook
    /// socket. A version on trial does too: when it goes back to one without `hooks relay`, they are HTTP ones again
    /// (hooks::fit_hooks_to_current).
    async fn replace_http_hooks(&self) {
        let file = self.cfg.claude_dir.join("settings.json");
        // The gasho-daemon that stays across updates, as "hooks install" writes it (lasting_program).
        let program = self.launched.mcp_program.clone().unwrap_or_default();
        let port = self.cfg.hook_port;
        let _ = tokio::task::spawn_blocking(move || {
            crate::hooks::replace_http_hooks(&file, &program, port, &|s| log!("{s}"));
        })
        .await;
    }

    /// Ends gasho-daemon with `code` once it has done what `exit` does. Only the first call counts: an update may end it
    /// while a signal does (exit in daemon.ts).
    pub async fn quit(&self, code: i32) {
        if self.exiting.swap(true, Ordering::SeqCst) {
            return std::future::pending().await;
        }
        self.exit().await;
        // An update switched `current`: to a version without `hooks relay` (back to one before it), the hooks must be
        // of the form it has.
        if code == crate::self_update::UPDATE_EXIT_CODE
            && let Some(u) = self.updater.get()
        {
            // On this thread, which stops the rest for as long (5 s at most): it starts the new version to ask it, and
            // nothing else may start meanwhile (runtime() in main.rs).
            crate::hooks::fit_hooks_to_current(u.layout(), &|s| log!("{s}"));
        }
        crate::runlog::stopped(code);
        std::process::exit(code);
    }

    /// Runs gasho-daemon anew in the place of this one, once it has done what `exit` does: this machine was registered
    /// while it ran (direct.rs).
    pub async fn run_anew(&self) {
        if self.exiting.swap(true, Ordering::SeqCst) {
            return std::future::pending().await;
        }
        // No failure of a version on trial: its next start tries it again.
        if let Some(u) = self.updater.get() {
            u.stopped_on_trial();
        }
        self.exit().await;
        crate::runlog::stopped_to_run_anew();
        let e = crate::direct::exec().await;
        // Its service starts it again.
        log!("could not run gasho-daemon anew: {e}");
        crate::runlog::stopped(crate::self_update::UPDATE_EXIT_CODE);
        std::process::exit(crate::self_update::UPDATE_EXIT_CODE);
    }

    /// `direct.enable`, `direct.disable` and `direct.status` of the control socket.
    pub(crate) async fn control_direct(&self, op: &str) -> Value {
        match self.direct.get() {
            Some(d) => d.control(op).await,
            None => crate::direct::control_registered(op, self.cfg.server.as_deref()),
        }
    }

    /// Before gasho-daemon ends (exit in daemon.ts): the plan's usage is no longer read, the plugins' daemon parts stop
    /// (each runs its `stop`, killed after a few seconds: PluginRunner::stop_all), so that what they started, as a
    /// command run from a panel, does not stay behind, and the tokens per day are saved. The copies of sessions being
    /// asked (ask_copy.rs), the sessions' browsers (browser.rs) and nvidia-smi (monitor/smi.rs) stop too. The app-servers
    /// of Codex and the agents that run in relays (acp_relay.rs) do not.
    pub async fn exit(&self) {
        // At once: the messages that come meanwhile are still taken, and would have it start again.
        self.monitor.close();
        if let Some(d) = self.direct.get() {
            d.stop();
        }
        self.reading.plan_usage.stop();
        self.reading.turn_titles.stop();
        self.github_ref_resolver.stop();
        tokio::join!(self.plugins.stop_all(), self.ask_copies.stop_all());
        // The app-servers, and the agents in relays, go on with their turns for the gasho-daemon that starts next.
        // Together: launchd kills what has not ended 20 s after it was asked to.
        tokio::join!(
            self.browsers.stop_all(),
            self.reply_htmls.stop_all(),
            self.monitor.end(),
            self.codex.detach_all(),
            self.antigravity.detach_all(),
            self.qwen.detach_all(),
            self.codex_acp.detach_all()
        );
        self.reading.token_days.lock().unwrap().save_now();
    }

    /// The session a plugin's call names, as this daemon tracks it: its folder, and the repositories found inside it.
    /// A plugin never gets a folder the browser named, only these. `managed`: Gasho started it (managed.json), and
    /// keeps the name it was given.
    pub(crate) async fn plugin_session(&self, session_id: &str) -> Option<SessionWire> {
        if self.codex.has(session_id) {
            return self.codex_plugin_session(session_id).await;
        }
        if self.acp_has(session_id) {
            return self.antigravity_plugin_session(session_id).await;
        }
        let info = self.state.lock().unwrap().tracked.get(session_id).cloned()?;
        let managed = self
            .launched
            .managed
            .lock()
            .unwrap()
            .get(session_id)
            .map(|m| m.name.clone());
        let (_, repos, _) = self.folder_details(&info.cwd).await;
        Some(SessionWire {
            agent: Some(gasho_protocol::AgentKind::Claude),
            cwd: info.cwd,
            git_branch: info.git_branch,
            github: info.github,
            managed: managed.is_some(),
            // As daemon.ts: the name Gasho gave it, else the list's; an empty one is none.
            name: managed.or(info.name).filter(|n| !n.is_empty()),
            repos: repos
                .unwrap_or_default()
                .into_iter()
                .map(|r| SessionWireReposItem {
                    branch: r.branch,
                    github: r.github,
                    path: r.path,
                })
                .collect(),
            run: self.plugin_run_wire(session_id),
            session_id: session_id.into(),
        })
    }

    /// Watches Claude Code's sessions folder: a session that starts, ends or changes its state writes there. Only a
    /// session that may have started or ended has `claude agents --json` read again, and a file only opened or read
    /// (as the states are read) has nothing read again.
    fn watch_sessions(self: &Arc<Self>) -> Option<notify::RecommendedWatcher> {
        use notify::Watcher;
        let d = self.clone();
        let rt = tokio::runtime::Handle::current();
        let mut watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            if !may_change_state(&e) {
                return;
            }
            let list = may_start_or_end(&e);
            let d = d.clone();
            rt.spawn(async move {
                d.schedule_states(None);
                if list {
                    d.schedule_refresh(Duration::from_millis(300));
                }
            });
        })
        .ok()?;
        match watcher.watch(
            &self.cfg.claude_dir.join("sessions"),
            notify::RecursiveMode::NonRecursive,
        ) {
            Ok(()) => Some(watcher),
            Err(e) => {
                log!("cannot watch the sessions directory; relying on polling {e}");
                None
            }
        }
    }

    fn on_ready(self: &Arc<Self>) {
        // The terminals belonged to the connection before: the browsers open them again.
        self.shells.close_all();
        self.browsers.close_views();
        self.reply_htmls.close_views();
        // So did whoever looked at the hardware monitor: the Gasho server says again whether someone does.
        self.monitor.stop();
        self.launch_on_ready();
        self.automations_on_ready();
        self.scheduled_on_ready();
        {
            let mut s = self.state.lock().unwrap();
            s.sent.forget();
            s.repos_sent.clear();
        }
        self.emit_sessions();
        self.emit_capabilities();
        self.emit_automations();
        self.emit_scheduled();
        self.emit_repos();
        self.emit_all_token_days();
        // Hook events kept while disconnected go after the sessions they are of.
        self.hub.flush_queued();
        spawn(self, |d| async move { d.emit_memory().await });
        // Also tells the Gasho server that this gasho-daemon runs plugins.
        self.plugins.status(true);
        self.plugins.connected();
        // Said again by this connection's Gasho server, if it relays them (hub.features).
        if let Some(w) = self.plugins.component_host() {
            w.relays_hub_calls(false);
            let hub = self.hub.clone();
            w.connected(move || hub.connected_for().is_some_and(|t| t >= VIEW_WAIT));
        }
    }

    /// Whether the Claude Code running `session_id` in `cwd` is one that a plugin's daemon part runs in its own folder
    /// (in the plugins' data folder): no session of Gasho's, neither listed nor heard. One that Gasho started there
    /// (session.launch, or opened again; managed.json keeps it across a restart) is one of Gasho's: a plugin's page
    /// talks with it about the files of its folder (4rtofl/Gasho.Epic#351). A copy of a session that is asked
    /// (ask_copy.rs) never is, whatever its id.
    pub(crate) fn runs_for_plugin(&self, cwd: &str, session_id: &str) -> bool {
        self.ask_copies.holds(Path::new(cwd))
            || is_inside(Path::new(cwd), &self.cfg.plugin_data_dir) && !self.managed().has(session_id)
    }

    /// Whether a hook comes from a Claude Code that a plugin's daemon part runs in its own folder (runs_for_plugin).
    fn is_from_plugin(&self, payload: &Value) -> bool {
        let text = |key| payload.get(key).and_then(Value::as_str);
        text("cwd").is_some_and(|cwd| self.runs_for_plugin(cwd, text("session_id").unwrap_or_default()))
    }

    pub(crate) fn on_hook(self: &Arc<Self>, payload: &Value) {
        if self.is_from_plugin(payload) {
            return;
        }
        self.hook_seen(payload);
        self.note_transcript_path(payload);
        self.note_permission_mode(payload);
        let Some(ev) = summarize_hook(payload, now_ms()) else {
            return;
        };
        self.read_after_hook(&ev.event, &ev.session_id);
        if ev.event == "UserPromptSubmit" {
            self.turn_started(&ev.session_id);
            self.forget_stopped_turn(&ev.session_id);
        }
        if ev.event == "StopFailure" {
            self.subtask_stopped(&ev.session_id);
            self.commander_ended(&ev.session_id, true);
        }
        if ev.event == "Stop" {
            self.commander_ended(&ev.session_id, false);
            self.title_turn(&ev.session_id, payload);
            self.automation_turn_ended(&ev.session_id, payload);
            self.browsers.turn_over(&ev.session_id);
            self.note_ended_turn(&ev.session_id, payload);
        }
        let session_id = ev.session_id.clone();
        self.hook_relay.pass(ev);
        // Hooks often mean the status changed: the states are read again soon. A working session sends hooks for every
        // tool call, and `claude agents --json` is as heavy as Claude Code: it is read again only when a session starts
        // or ends. Only this session's state, tokens and screen: another session's state is seen once its Claude Code
        // writes its file (watch_sessions), and what only its screen shows at the next read of all of them.
        self.schedule_states(Some(&session_id));
        if matches!(
            payload.get("hook_event_name").and_then(Value::as_str),
            Some("SessionStart" | "SessionEnd")
        ) {
            self.schedule_refresh(Duration::from_millis(250));
        }
    }

    /// What the status line of a session reported: its context window, the plan's usage limits and fast mode. A report that
    /// changes nothing keeps the time of the one before, which is that of the reply it came from.
    fn apply_status_line(self: &Arc<Self>, payload: &Value) {
        let Some(report) = status_line_of(payload, now_ms()) else {
            return;
        };
        let mut changed = false;
        {
            let mut s = self.state.lock().unwrap();
            let Some(info) = s.tracked.get_mut(&report.session_id) else {
                return;
            };
            if let Some(c) = report.context
                && !info
                    .context
                    .as_ref()
                    .is_some_and(|o| o.used == c.used && o.size == c.size && o.percent == c.percent)
            {
                info.context = Some(c);
                changed = true;
            }
            if let Some(l) = report.limits
                && !info
                    .limits
                    .as_ref()
                    .is_some_and(|o| o.five_hour == l.five_hour && o.seven_day == l.seven_day)
            {
                info.limits = Some(l);
                changed = true;
            }
            if report.fast.is_some() && report.fast != info.fast {
                info.fast = report.fast;
                changed = true;
            }
        }
        if changed {
            self.schedule_emit();
        }
    }

    fn schedule_emit(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state.lock().unwrap().emit_pending, true) {
            return;
        }
        spawn(self, |d| async move {
            tokio::time::sleep(EMIT_DELAY).await;
            d.state.lock().unwrap().emit_pending = false;
            d.emit_sessions();
        });
    }

    /// Refreshes one at a time; one asked for meanwhile runs after it (refreshAgain in daemon.ts). The states and the
    /// screens are read again the same way, each beside the others: a screen may take long to read.
    pub fn start_refreshing(self: &Arc<Self>) {
        spawn(self, |d| async move {
            loop {
                d.refresh_now.notified().await;
                let (waiters, moved): (_, HashSet<String>) = {
                    let mut s = d.state.lock().unwrap();
                    // One asked for from now on runs after this one (schedule_refresh).
                    s.refresh_pending = false;
                    s.refresh_running = true;
                    (
                        std::mem::take(&mut s.refresh_waiters),
                        s.moved.values().cloned().collect(),
                    )
                };
                d.refresh().await;
                let joiners = {
                    let mut s = d.state.lock().unwrap();
                    s.refresh_running = false;
                    s.moved_listed = moved;
                    std::mem::take(&mut s.refresh_joiners)
                };
                for w in waiters.into_iter().chain(joiners) {
                    let _ = w.send(());
                }
            }
        });
        spawn(self, |d| async move {
            loop {
                d.states_now.notified().await;
                // Asked for already by a read that took it in.
                let Some(only) = d.state.lock().unwrap().states_due.take() else {
                    continue;
                };
                d.read_states(only.as_ref()).await;
            }
        });
        spawn(self, |d| async move {
            loop {
                d.screens_now.notified().await;
                let Some(only) = d.state.lock().unwrap().screens_due.take() else {
                    continue;
                };
                d.read_screens(only.as_ref()).await;
                d.emit_sessions();
            }
        });
    }

    /// Reads the sessions again, and returns once they are sent. Called while a refresh runs, it waits for the next one
    /// to end: the one running may have read `claude agents` before what the caller changed, and a session just
    /// started would then reach the browser after the answer that opens its page (which would say it is gone).
    pub async fn refresh_wait(self: &Arc<Self>) {
        let (tx, rx) = oneshot::channel();
        self.state.lock().unwrap().refresh_waiters.push(tx);
        self.refresh_now.notify_one();
        let _ = rx.await;
    }

    /// Returns once the sessions have been read again: at the end of the refresh that runs now, else of one asked for
    /// now. Unlike refresh_wait, a refresh that runs is not followed by another: what `session.list` asks for is
    /// a list no older than when it asked (Daemon::listed_now), not one that has what the caller changed.
    pub async fn refresh_join(self: &Arc<Self>) {
        let (tx, rx) = oneshot::channel();
        let ask = {
            let mut s = self.state.lock().unwrap();
            if s.refresh_running {
                s.refresh_joiners.push(tx);
                false
            } else {
                s.refresh_waiters.push(tx);
                true
            }
        };
        if ask {
            self.refresh_now.notify_one();
        }
        let _ = rx.await;
    }

    /// Asks for a refresh after `delay`. It is pending until it starts (start_refreshing), also while one runs.
    pub fn schedule_refresh(self: &Arc<Self>, delay: Duration) {
        if std::mem::replace(&mut self.state.lock().unwrap().refresh_pending, true) {
            return;
        }
        spawn(self, move |d| async move {
            tokio::time::sleep(delay).await;
            d.refresh_now.notify_one();
        });
    }

    /// Reads the states again soon (STATUS_READ_DELAY): those of `session_id`'s session only, or of all of them (None).
    /// What is asked for meanwhile is read with it.
    fn schedule_states(self: &Arc<Self>, session_id: Option<&str>) {
        {
            let mut s = self.state.lock().unwrap();
            let only = session_id.map(|id| HashSet::from([id.to_string()]));
            ask_for(&mut s.states_due, only.as_ref());
            if std::mem::replace(&mut s.states_pending, true) {
                return;
            }
        }
        spawn(self, |d| async move {
            tokio::time::sleep(STATUS_READ_DELAY).await;
            d.state.lock().unwrap().states_pending = false;
            d.states_now.notify_one();
        });
    }

    /// Reads the states of `only`'s sessions (None: all of them) again now, beside what else is read.
    fn read_states_soon(&self, only: Option<&HashSet<String>>) {
        ask_for(&mut self.state.lock().unwrap().states_due, only);
        self.states_now.notify_one();
    }

    /// Reads the sessions again without `claude agents --json`: the state each Claude Code wrote last in its file and
    /// the tokens (those of the last reply go in the same list as the end of the work), then sends them. What the
    /// screens of the sessions Gasho started show (a permission dialog among them) is read next. `only`: these
    /// sessions only (after a hook of theirs), else all of them.
    async fn read_states(self: &Arc<Self>, only: Option<&HashSet<String>>) {
        self.read_statuses(only).await;
        self.count_tokens(only).await;
        self.emit_sessions();
        self.flush_waiting_inputs();
        ask_for(&mut self.state.lock().unwrap().screens_due, only);
        self.screens_now.notify_one();
    }

    async fn read_screens(self: &Arc<Self>, only: Option<&HashSet<String>>) {
        let _one = self.screens.lock().await;
        self.read_managed_screens_of(only).await;
    }

    /// The state each session's Claude Code wrote last in its file, read again without the list (which took 20 s and
    /// more on a busy machine). `only`: these sessions only, else all of them.
    async fn read_statuses(self: &Arc<Self>, only: Option<&HashSet<String>>) {
        let pids: Vec<(String, Int)> = {
            let s = self.state.lock().unwrap();
            s.tracked
                .values()
                .filter(|i| reads(only, &i.session_id))
                .filter_map(|i| i.pid.map(|p| (i.session_id.clone(), p)))
                .collect()
        };
        let mut read = Vec::new();
        for (id, pid) in pids {
            read.push((id, read_registry(&self.cfg.claude_dir, pid).await));
        }
        // A file that names another session: its Claude Code went on with another conversation (/clear), which the list
        // has under the new id. Read once for each, also while the list still has the one before. A read of some
        // sessions only keeps what the others' files named: it would be new again at the next read of all of them.
        let moved: HashMap<String, String> = read
            .iter()
            .filter_map(|(id, reg)| {
                let to = reg.as_ref()?.session_id.clone().filter(|s| !s.is_empty() && s != id)?;
                Some((id.clone(), to))
            })
            .collect();
        let mut states = Vec::new();
        let relist = {
            let mut s = self.state.lock().unwrap();
            let relist = {
                let known: HashSet<&String> = s.moved.values().collect();
                moved.values().any(|to| !known.contains(to))
            };
            match only {
                None => s.moved = moved,
                Some(_) => {
                    for (id, _) in &read {
                        s.moved.remove(id);
                    }
                    s.moved.extend(moved);
                }
            }
            for (id, reg) in read {
                let Some((reg, claude)) = reg.and_then(|r| registry_state(&r).map(|c| (r, c))) else {
                    continue;
                };
                if let Some(info) = s.tracked.get_mut(&id) {
                    apply_status(info, None, Some(&reg));
                    self.saw_status(&id, info.status);
                    states.push((id, claude));
                }
            }
            relist
        };
        // As a refresh does with it: the background work that this state says has ended is let go of, and a transcript
        // written since the session was first seen (on its first message) is followed.
        // A transcript read for the first time is not waited for: the other sessions' states are sent meanwhile.
        for (id, claude) in states {
            self.follow_with(&id, claude, false).await;
        }
        if relist {
            self.schedule_refresh(Duration::ZERO);
        }
    }

    /// Reads the sessions again and sends them.
    async fn refresh(self: &Arc<Self>) {
        match self.list_claude(None).await {
            Ok(rows) => {
                let before = std::mem::replace(&mut self.state.lock().unwrap().listed, rows.len());
                if before > 0 && rows.is_empty() {
                    log!("claude agents --json listed no sessions ({before} before)");
                }
                self.follow_new_ids(&rows).await;
                let mut seen = Vec::new();
                for row in rows.clone() {
                    let (Some(id), Some(cwd)) = (row.session_id.clone(), row.cwd.clone()) else {
                        continue;
                    };
                    if id.is_empty() || cwd.is_empty() || self.runs_for_plugin(&cwd, &id) {
                        continue;
                    }
                    seen.push(id.clone());
                    if self.hibernated_row(&row).await {
                        continue;
                    }
                    self.state
                        .lock()
                        .unwrap()
                        .tracked
                        .entry(id.clone())
                        .or_insert_with(|| new_session(&row));
                    self.update(&id, &row).await;
                }
                // A hibernated session's conversation can still be read.
                let asleep = self.hibernated_ids();
                let kept = self.kept_unlisted(&seen, &asleep).await;
                let stays = |id: &String| seen.contains(id) || asleep.contains(id) || kept.contains(id);
                let gone: Vec<String> = {
                    let mut s = self.state.lock().unwrap();
                    let gone = s.tracked.keys().filter(|id| !stays(id)).cloned().collect();
                    s.tracked.retain(|id, _| stays(id));
                    s.named_in_file.retain(|id| stays(id));
                    gone
                };
                self.sessions_gone(&gone);
                self.launched.following_new_ids.store(false, Ordering::SeqCst);
                self.after_refresh(&rows, &seen.iter().cloned().collect()).await;
                self.forget_conversations().await;
                self.read_screens(None).await;
                self.count_tokens(None).await;
                self.emit_sessions();
                self.refreshed();
                self.state.lock().unwrap().listed_last = true;
            }
            Err(e) => {
                self.state.lock().unwrap().listed_last = !machine::found(&self.cfg.claude_bin);
                log!("refresh failed {e}");
            }
        }
        if self.launched.following_new_ids.swap(false, Ordering::SeqCst) {
            self.emit_sessions();
        }
        // Also after a failed one: the sessions from before the restart would otherwise show on as if they still ran.
        let first = !std::mem::replace(&mut self.state.lock().unwrap().refreshed, true);
        if first {
            self.emit_sessions();
            for w in std::mem::take(&mut self.state.lock().unwrap().first_refresh_waiters) {
                let _ = w.send(());
            }
        }
    }

    /// The tracked sessions that `claude agents` left out (`seen` has those it listed) but whose Claude Code still runs
    /// them, kept for UNLISTED_REFRESHES and UNLISTED_FOR. A Claude Code runs a session while its process runs and its
    /// file (~/.claude/sessions/<pid>.json) names that session: the PID of one that has ended may have been given to
    /// another process, which names another session, or none.
    async fn kept_unlisted(&self, seen: &[String], asleep: &[String]) -> HashSet<String> {
        let unlisted: Vec<(String, Int)> = {
            let s = self.state.lock().unwrap();
            s.tracked
                .iter()
                .filter(|(id, _)| !seen.contains(id) && !asleep.contains(id))
                .filter_map(|(id, info)| info.pid.map(|pid| (id.clone(), pid)))
                .collect()
        };
        let mut running = Vec::new();
        for (id, pid) in unlisted {
            if is_alive(pid.0)
                && read_registry(&self.cfg.claude_dir, pid)
                    .await
                    .is_some_and(|r| r.session_id.as_deref() == Some(id.as_str()))
            {
                running.push(id);
            }
        }
        let now = Instant::now();
        let mut s = self.state.lock().unwrap();
        // Those listed again, and those gone, start over.
        let mut before = std::mem::take(&mut s.unlisted);
        let mut kept = HashSet::new();
        for id in running {
            let (times, since) = before.remove(&id).unwrap_or((0, now));
            let times = times + 1;
            if times < UNLISTED_REFRESHES || now.duration_since(since) < UNLISTED_FOR {
                s.unlisted.insert(id.clone(), (times, since));
                kept.insert(id);
            } else {
                log!(
                    "session {id} runs on but claude agents --json has left it out {times} times; it is taken as gone"
                );
            }
        }
        kept
    }

    /// Returns once the first refresh has ended, or after FIRST_REFRESH_WAIT. Until then a session may be one not read
    /// yet: gasho-daemon connects to the Gasho server before it first reads the sessions, and the browsers read the
    /// sessions they show again as soon as it connects.
    pub(crate) async fn first_refresh(&self) {
        let ended = {
            let mut s = self.state.lock().unwrap();
            if s.refreshed {
                return;
            }
            let (tx, rx) = oneshot::channel();
            s.first_refresh_waiters.push(tx);
            rx
        };
        let _ = tokio::time::timeout(FIRST_REFRESH_WAIT, ended).await;
    }

    /// A session this daemon tracks; one it does not is looked for again after the first refresh.
    pub(crate) async fn tracked_session(&self, session_id: &str) -> Option<SessionInfo> {
        let find = || self.state.lock().unwrap().tracked.get(session_id).cloned();
        if let Some(info) = find() {
            return Some(info);
        }
        self.first_refresh().await;
        find()
    }

    async fn update(self: &Arc<Self>, id: &str, row: &AgentRow) {
        let reg = match row.pid {
            Some(pid) if pid.0 != 0 => read_registry(&self.cfg.claude_dir, pid).await,
            _ => None,
        };
        let cwd = self
            .state
            .lock()
            .unwrap()
            .tracked
            .get(id)
            .map(|i| i.cwd.clone())
            .unwrap_or_default();
        let (github, repos, worktree) = self.folder_details(&cwd).await;
        let claude = claude_state(row, reg.as_ref());
        // While they agree, a name changed in the file is the one `claude agents` would list (listed_now).
        let named_in_file = row.name.is_some() && reg.as_ref().is_some_and(|r| r.name == row.name);
        {
            let mut s = self.state.lock().unwrap();
            let Some(info) = s.tracked.get_mut(id) else { return };
            info.pid = row.pid;
            info.kind = row.kind.clone();
            info.name = row.name.clone();
            info.started_at = row.started_at;
            apply_status(info, Some(row), reg.as_ref());
            self.saw_status(id, info.status);
            info.rc_mode = rc_mode_of(reg.as_ref());
            info.bridge_session_id = reg.and_then(|r| r.bridge_session_id);
            info.github = github;
            info.repos = repos;
            info.worktree = worktree;
            if named_in_file {
                s.named_in_file.insert(id.to_string());
            } else {
                s.named_in_file.remove(id);
            }
        }
        self.follow(id, claude).await;
    }

    /// The GitHub repository, the repositories inside, and the worktree of a folder, each found again after a while.
    pub(crate) async fn folder_details(
        &self,
        cwd: &str,
    ) -> (Option<GitHubRepo>, Option<Vec<SessionRepo>>, Option<SessionWorktree>) {
        let (github, repos, worktree) = {
            let s = self.state.lock().unwrap();
            (
                fresh(&s.github, cwd, GITHUB_CACHE),
                fresh(&s.repos, cwd, REPOS_CACHE),
                fresh(&s.worktrees, cwd, REPOS_CACHE),
            )
        };
        let dir = PathBuf::from(cwd);
        let github = match github {
            Some(g) => g,
            None => {
                let g = github_repo_of(&dir).await;
                self.state
                    .lock()
                    .unwrap()
                    .github
                    .insert(cwd.into(), (Instant::now(), g.clone()));
                g
            }
        };
        let repos = match repos {
            Some(r) => r,
            None => {
                let r = nested_repos(&dir).await;
                self.state
                    .lock()
                    .unwrap()
                    .repos
                    .insert(cwd.into(), (Instant::now(), r.clone()));
                r
            }
        };
        let worktree = match worktree {
            Some(w) => w,
            None => {
                let w = worktree_of(&dir).await;
                self.state
                    .lock()
                    .unwrap()
                    .worktrees
                    .insert(cwd.into(), (Instant::now(), w.clone()));
                w
            }
        };
        (github, repos, worktree)
    }

    /// The sessions as the screens are told them, from those tracked.
    fn sessions_view(&self, tracked: Vec<SessionInfo>) -> Vec<SessionInfo> {
        let mut sessions = self.launched_view(tracked);
        self.with_permission_requests(&mut sessions);
        sessions.extend(self.codex_view());
        sessions.extend(self.antigravity_view());
        self.with_awaiting(&mut sessions);
        self.with_rerouted(&mut sessions);
        self.with_subtasks(&mut sessions);
        self.with_handoff(&mut sessions);
        self.with_trust_requests(&mut sessions);
        self.with_pins(&mut sessions);
        self.with_screen(&mut sessions);
        self.with_browsers(&mut sessions);
        sessions
    }

    /// The sessions as the screens see them now, for the plugins' components (sessions.all).
    pub(crate) fn plugin_sessions(&self) -> Vec<SessionInfo> {
        let tracked: Vec<SessionInfo> = self.state.lock().unwrap().tracked.values().cloned().collect();
        self.sessions_view(tracked)
    }

    /// The registered repositories as last read.
    pub(crate) fn registered_now(&self) -> Vec<RegisteredRepo> {
        self.state.lock().unwrap().registered_repos.clone()
    }

    pub fn emit_sessions(&self) {
        let tracked: Vec<SessionInfo> = {
            let s = self.state.lock().unwrap();
            if !s.refreshed {
                return;
            }
            s.tracked.values().cloned().collect()
        };
        // A session whose transcript is read for the first time has none of what it says yet (its title, its branch, its
        // model): it is sent once it is read (follow_with).
        let tracked: Vec<SessionInfo> = tracked
            .into_iter()
            .filter(|i| !self.reading.first_reading(&i.session_id))
            .collect();
        if self.launched.following_new_ids.load(Ordering::SeqCst) {
            return;
        }
        self.forget_trusts();
        let mut sessions = self.sessions_view(tracked);
        self.see_subtasks(&sessions);
        if let Some(w) = self.plugins.components() {
            w.sessions_now(|| {
                let json = sessions.iter().filter_map(|i| serde_json::to_value(i).ok());
                json.map(|v| crate::wasm_plugins::session_of(&self.cfg.machine_id, &v))
                    .collect()
            });
        }
        let mut s = self.state.lock().unwrap();
        sessions.sort_by_key(|i| std::cmp::Reverse(i.last_activity_at.map_or(0, |a| a.0)));
        if !self.hub.connected() {
            return;
        }
        let Some(m) = s.sent.next(sessions) else {
            return;
        };
        // Sent under the lock: a sessions.changed is of the list taken before it, and must reach the Gasho server after
        // the one of that list.
        self.hub.send(m);
    }

    pub async fn refresh_folders(self: &Arc<Self>) {
        let cwds: Vec<String> = self
            .state
            .lock()
            .unwrap()
            .tracked
            .values()
            .map(|i| i.cwd.clone())
            .chain(self.codex.sessions().into_iter().map(|s| s.cwd))
            .chain(self.antigravity.sessions().into_iter().map(|s| s.cwd))
            .chain(self.qwen.sessions().into_iter().map(|s| s.cwd))
            .chain(self.codex_acp.sessions().into_iter().map(|s| s.cwd))
            .collect();
        let folders = launchable_folders(&home_dir(), &cwds).await;
        // Not waited for (git runs in every folder), and read again also when the folders are the same: their
        // repositories gain and lose worktrees.
        let f = folders.clone();
        spawn(self, |d| async move { d.refresh_folder_repos(f).await });
        {
            let mut s = self.state.lock().unwrap();
            if folders == s.folders {
                return;
            }
            s.folders = folders;
        }
        self.emit_capabilities();
        self.plugins.folders_changed();
    }

    async fn refresh_folder_repos(self: &Arc<Self>, folders: Vec<String>) {
        let read = self.folder_repos_read.fetch_add(1, Ordering::SeqCst) + 1;
        let repos = folders_repos(&folders).await;
        {
            let mut s = self.state.lock().unwrap();
            if read != self.folder_repos_read.load(Ordering::SeqCst) || repos == s.folder_repos {
                return;
            }
            s.folder_repos = repos;
        }
        self.emit_capabilities();
    }

    /// The repositories inside `dir` are read again when next asked for (a worktree there was removed).
    pub fn forget_folder(&self, dir: &str) {
        self.state.lock().unwrap().repos.remove(dir);
    }

    /// Reads the registered repositories again, each with git (after repo.register, repo.unregister and the removal of
    /// a worktree).
    pub async fn refresh_repos(self: &Arc<Self>) {
        self.read_repos(true).await;
    }

    /// The read every ten seconds: git only for the repositories whose files changed (repos.rs), and none while the
    /// last one has not ended. False: it was skipped.
    async fn refresh_repos_periodic(self: &Arc<Self>) -> bool {
        struct Ended<'a>(&'a AtomicBool);
        impl Drop for Ended<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        if self.repos_periodic.swap(true, Ordering::SeqCst) {
            return false;
        }
        let _ended = Ended(&self.repos_periodic);
        self.read_repos(false).await;
        true
    }

    async fn read_repos(self: &Arc<Self>, fresh: bool) {
        let read = self.repos_read.fetch_add(1, Ordering::SeqCst) + 1;
        let repos = self.registered.lock().await.read(fresh).await;
        {
            let mut s = self.state.lock().unwrap();
            // A later read that has ended is newer. One still under way is not waited for by who waits for this one
            // (the removal of a worktree, before it sends worktree.removed): this one is told all the same.
            if read < s.registered_repos_read {
                return;
            }
            s.registered_repos_read = read;
            s.registered_repos = repos;
        }
        self.emit_repos();
    }

    fn emit_repos(&self) {
        let mut s = self.state.lock().unwrap();
        let Ok(json) = serde_json::to_string(&s.registered_repos) else {
            return;
        };
        if json == s.repos_sent || !self.hub.connected() {
            return;
        }
        s.repos_sent = json;
        let repos = s.registered_repos.clone();
        drop(s);
        self.hub.send(DaemonToHub::Repos { repos });
    }

    /// Tells how much of the memory is used, every MEMORY_REFRESH from now on.
    fn tell_memory(self: &Arc<Self>) {
        every(self, MEMORY_REFRESH, |d| async move { d.emit_memory().await });
    }

    async fn emit_memory(&self) {
        let memory = machine::read_memory().await;
        self.hub.send(DaemonToHub::Memory { memory });
    }

    /// Looks at Claude Code and its accounts (its login is the default account's), then at the models each offers, and
    /// tells the Gasho server when what it found changed.
    pub(crate) async fn refresh_claude(self: &Arc<Self>) {
        self.refresh_claude_cli().await;
        self.refresh_model_catalogs().await;
        self.merge_accounts_now_read().await;
    }

    /// Reads the models Claude Code offers each account (Accounts::refresh_catalogs); tells the Gasho server when they,
    /// or the accounts taken to be in the Cyber Verification Program by them, changed: also its sessions, which show it.
    pub(crate) async fn refresh_model_catalogs(self: &Arc<Self>) {
        if self.accounts.refresh_catalogs(now_ms()).await {
            self.emit_capabilities();
            self.emit_sessions();
        }
    }

    /// Looks at Claude Code and its accounts' logins.
    pub(crate) async fn refresh_claude_cli(self: &Arc<Self>) {
        use crate::accounts::Agent;
        let read = self.claude_read.fetch_add(1, Ordering::SeqCst) + 1;
        let default = self.accounts.default_id(Agent::Claude);
        let env = self.accounts.env(Agent::Claude, &default);
        let claude_json = self.accounts.claude_json(&default);
        let (claude, accounts_changed) = tokio::join!(
            machine::detect_claude(&self.cfg.claude_bin, &env, &claude_json),
            self.accounts.refresh(Agent::Claude)
        );
        {
            let mut s = self.state.lock().unwrap();
            if read != self.claude_read.load(Ordering::SeqCst) {
                return;
            }
            if s.claude.as_ref() == Some(&claude) {
                drop(s);
                if accounts_changed {
                    self.emit_capabilities();
                }
                return;
            }
            s.claude = Some(claude.clone());
        }
        log!(
            "Claude Code {}: {}",
            claude.version.as_deref().unwrap_or("(version unknown)"),
            claude.status
        );
        self.emit_capabilities();
    }

    /// Looks for Codex and its accounts (its login is the default account's), and tells the Gasho server when what
    /// it found changed.
    pub(crate) async fn refresh_codex(self: &Arc<Self>) {
        use crate::accounts::Agent;
        // codex-acp's models, once, while Codex's sessions start over it.
        spawn(self, |d| async move { d.read_codex_acp_models().await });
        let read = self.codex_read.fetch_add(1, Ordering::SeqCst) + 1;
        let env = self.accounts.default_env(Agent::Codex);
        let codex = machine::detect_codex(&self.cfg.codex_bin, &env).await;
        let accounts_changed = if codex.is_some() {
            self.accounts.refresh(Agent::Codex).await
        } else {
            self.accounts.forget_states(Agent::Codex);
            false
        };
        {
            let mut s = self.state.lock().unwrap();
            if read != self.codex_read.load(Ordering::SeqCst) {
                return;
            }
            if s.codex == codex {
                drop(s);
                if accounts_changed {
                    self.emit_capabilities();
                }
                return;
            }
            s.codex = codex.clone();
        }
        match codex {
            Some(c) => log!(
                "Codex {}: {}",
                c.version.as_deref().unwrap_or("(version unknown)"),
                c.status
            ),
            None => log!("Codex is not installed"),
        }
        self.emit_capabilities();
        // Not waited for: the capabilities are sent again once they are read. Not at each refresh, which would start
        // the app-server of a Codex that does not say them again and again.
        if self.codex_available() {
            spawn(self, |d| async move {
                if let Err(e) = d.read_codex_models().await {
                    log!("could not read the models of Codex {e}");
                }
            });
        }
    }

    /// The models Codex offers. While its sessions start over codex-acp, they are codex-acp's, named as the app-server
    /// names them.
    fn codex_models(&self) -> Option<Vec<AgentModel>> {
        if crate::settings::read(&self.cfg.state_dir).codex_acp {
            crate::codex_acp::merge_models(self.codex_acp.models(), self.codex.models())
        } else {
            self.codex.models()
        }
    }

    pub(crate) fn emit_capabilities(&self) {
        if !self.hub.connected() {
            return;
        }
        let codex_models = self.codex_models();
        let agy_models = self.antigravity.models();
        let qwen_models = self.qwen.models();
        let s = self.state.lock().unwrap();
        let pro = s.claude.as_ref().and_then(|c| c.subscription_type.as_deref()) == Some("pro");
        let models = s.models.as_ref().map(|m| {
            m.options
                .iter()
                .filter(|o| !(pro && o.id.as_str() == "fable"))
                .cloned()
                .collect()
        });
        let agents = MachineAgents {
            claude: s.claude.as_ref().map(|c| AgentInfo {
                status: c.status,
                version: c.version.clone(),
                can_launch: Some(true),
                operations: Some(CLAUDE_OPERATIONS.to_vec()),
                models: None,
            }),
            antigravity: s.antigravity.as_ref().map(|a| AgentInfo {
                can_launch: Some(true),
                operations: Some(antigravity::agy_operations(agy_models.as_deref())),
                models: agy_models,
                ..a.clone()
            }),
            codex: s.codex.as_ref().map(|c| AgentInfo {
                can_launch: Some(true),
                operations: Some(codex_operations(codex_models.as_deref())),
                models: codex_models,
                ..c.clone()
            }),
            // Once found (refresh_qwen).
            qwen: s.qwen.as_ref().map(|q| AgentInfo {
                can_launch: Some(true),
                operations: Some(antigravity::qwen_operations(qwen_models.as_deref())),
                models: qwen_models,
                ..q.clone()
            }),
        };
        let agy_usage = s.antigravity.is_some().then_some(true);
        let accounts = self
            .accounts
            .machine(s.claude.is_some(), s.codex.is_some(), s.antigravity.is_some());
        // The models Claude Code offers the default account, for new sessions (each account's are in `accounts`).
        // Absent until read: a screen goes on with `models`, the five of the /model picker.
        let model_catalog = self
            .accounts
            .catalog(&self.accounts.default_id(crate::accounts::Agent::Claude));
        let m = DaemonToHub::Capabilities {
            accounts: Some(accounts),
            can_automations: Some(true),
            can_reactions: Some(true),
            can_manage_accounts: Some(true),
            can_manage_antigravity_accounts: Some(true),
            can_add_api_account: Some(true),
            can_read_account_usage: Some(true),
            can_read_antigravity_usage: agy_usage,
            can_pick_account: Some(true),
            can_pick_codex_account: Some(true),
            can_pick_antigravity_account: Some(true),
            agents: Some(agents),
            can_end: Some(true),
            can_pin_sessions: Some(true),
            can_take_plugin_caller: Some(true),
            can_schedule_messages: Some(true),
            can_senju: Some(true),
            can_switch_account: Some(true),
            can_browser: Some(true),
            can_launch_browser: Some(true),
            // No Chromium draws on Windows yet (docs/windows.md).
            can_html: cfg!(unix).then_some(true),
            can_launch_html: cfg!(unix).then_some(true),
            can_monitor: Some(true),
            can_launch_tables: Some(true),
            can_launch_g2rusl: Some(true),
            can_launch_agent_model: Some(true),
            can_launch_orchestration: Some(true),
            orchestration_defaults: Some(crate::orchestration::profiles::defaults()),
            can_cancel_input: Some(true),
            can_follow_hub: Some(self.cfg.server.is_some()),
            can_launch: s.can_launch,
            can_list_skills: Some(true),
            can_list_cloneable: Some(true),
            can_read_git_hub_refs: Some(true),
            can_resolve_git_hub_refs: Some(true),
            can_read_file_encodings: Some(true),
            can_read_usage: Some(true),
            can_terminal: Some(s.can_launch),
            can_remove_worktree: Some(true),
            can_check_worktrees: Some(true),
            can_set_up_tools: Some(true),
            can_resume: Some(true),
            claude_subscription_type: s.claude.as_ref().and_then(|c| c.subscription_type.clone()),
            features: Some(INPUT_FEATURES.to_vec()),
            folder_repos: Some(s.folder_repos.clone()),
            folders: s.folders.clone(),
            host: self.host.get().cloned(),
            model_catalog,
            models,
            models_at: s.models.as_ref().map(|m| m.at),
            // Chats of Claude Code and of Codex (chat.rs).
            profiles: Some(vec![gasho_protocol::SessionProfile::Chat]),
            update: Some(self.update_info()),
        };
        drop(s);
        self.hub.send(m);
    }

    pub(crate) fn on_hub_message(self: &Arc<Self>, m: HubToDaemon) {
        use HubToDaemon as H;
        // The screen tools (screen.rs) first: an answer to one of their questions is theirs, whichever agent the
        // session runs.
        let Some(m) = self.on_screen_message(m) else { return };
        let Some(m) = self.on_browser_message(m) else { return };
        let Some(m) = self.on_html_message(m) else { return };
        // Whether someone looks at the hardware monitor (monitor.rs).
        let Some(m) = self.on_monitor_message(m) else { return };
        // What is asked of Codex's sessions (codex.rs), what the screen reads of a session (reads.rs), and the
        // sessions Gasho starts (launch.rs).
        let Some(m) = self.on_account_message(m) else { return };
        // The installations and logins of the agents, Git and the GitHub CLI (tools.rs).
        let Some(m) = self.on_setup_message(m) else { return };
        let Some(m) = self.on_automation_message(m) else {
            return;
        };
        let Some(m) = self.on_codex_message(m) else { return };
        let Some(m) = self.on_antigravity_message(m) else {
            return;
        };
        let Some(m) = self.on_read_message(m) else { return };
        let Some(m) = self.on_launch_message(m) else {
            return;
        };
        let Some(m) = self.on_busy_message(m) else { return };
        // Hibernation, forks, past conversations, folders and repositories (asleep.rs).
        let Some(m) = self.on_asleep_message(m) else {
            return;
        };
        // The views of the plugins' components (wasm_parts.rs).
        let Some(m) = self.on_view_message(m) else { return };
        let reply = match m {
            H::TerminalOpen {
                cols,
                rows,
                session_id,
                terminal,
            } => {
                // Before anything is waited for: a terminal.close may come next.
                let opening = self.shells.begin(terminal);
                let d = self.clone();
                tokio::spawn(async move {
                    // plugin_session itself does not wait: a plugin's call and the notification of a Stop hook use it.
                    let mut session = d.plugin_session(&session_id).await;
                    if session.is_none() {
                        d.first_refresh().await;
                        session = d.plugin_session(&session_id).await;
                    }
                    let cwd = session.map(|s| s.cwd);
                    d.shells.open_begun(opening, cwd, cols.0, rows.0).await;
                });
                return;
            }
            H::TerminalInput { data, terminal } => return self.shells.input(&terminal, data),
            H::TerminalResize { cols, rows, terminal } => return self.shells.resize(&terminal, cols.0, rows.0),
            H::TerminalClose { terminal } => return self.shells.close(&terminal),
            H::TerminalRedraw { terminal } => return self.shells.redraw(&terminal),
            H::TerminalEnd { terminal } => {
                let shells = self.shells.clone();
                tokio::spawn(async move { shells.end(&terminal).await });
                return;
            }
            H::Plugins { plugins } => return self.plugins.update(plugins),
            H::PluginCode {
                code,
                error,
                hash,
                plugin,
            } => return self.plugins.on_code(plugin, hash, code, error),
            H::PluginRequest {
                method,
                params,
                plugin,
                request_id,
                session_id,
                timeout_ms,
                write,
                caller,
            } => {
                let plugins = self.plugins.clone();
                // Who calls (call-context.caller of a component): "app" unless the Gasho server says (daemons.call of
                // the hub part: "hub").
                let caller = caller
                    .as_ref()
                    .and_then(|c| serde_json::to_value(c).ok()?.as_str().map(str::to_string))
                    .filter(|c| matches!(c.as_str(), "app" | "hub" | "automation"))
                    .unwrap_or_else(|| "app".into());
                tokio::spawn(async move {
                    plugins
                        .request(
                            request_id,
                            plugin,
                            session_id,
                            method,
                            params,
                            timeout_ms.0,
                            write == Some(true),
                            &caller,
                        )
                        .await
                });
                return;
            }
            // What this connection's Gasho server takes (sessions_sent.rs): forgotten at the next welcome.
            H::HubFeatures { features } => {
                let features: Vec<String> = features
                    .iter()
                    .filter_map(|f| serde_json::to_value(f).ok()?.as_str().map(str::to_string))
                    .collect();
                if let Some(w) = self.plugins.component_host() {
                    w.relays_hub_calls(features.iter().any(|f| f == "plugin.hub"));
                }
                return self.state.lock().unwrap().sent.features(&features);
            }
            H::SessionsGet => {
                self.state.lock().unwrap().sent.ask_whole();
                return self.emit_sessions();
            }
            H::DaemonUpdate { request_id, version } => DaemonToHub::CommandResult {
                request_id,
                result: self.start_update(&version),
            },
            H::SessionLaunch { request_id, .. }
            | H::SessionHandoff { request_id, .. }
            | H::SessionTrustFolder { request_id, .. }
            | H::SessionInput { request_id, .. }
            | H::SessionCancelInput { request_id, .. }
            | H::SessionRename { request_id, .. }
            | H::SessionPin { request_id, .. }
            | H::ScheduleCreate { request_id, .. }
            | H::ScheduleEdit { request_id, .. }
            | H::ScheduleCancel { request_id, .. }
            | H::SessionRemove { request_id, .. }
            | H::SessionEnd { request_id, .. }
            | H::WorktreeRemove { request_id, .. } => DaemonToHub::CommandResult {
                request_id,
                result: failed(NOT_YET),
            },
            // Answered by on_read_message.
            H::TranscriptGet { .. }
            | H::GitGraphGet { .. }
            | H::DirGet { .. }
            | H::FileGet { .. }
            | H::MediaGet { .. }
            | H::UsageGet { .. }
            | H::SessionSkills { .. }
            | H::GithubRefs { .. }
            | H::GithubRefsResolve { .. }
            | H::WorktreeCheck { .. }
            | H::FileWrite { .. } => return,
            // Answered by on_asleep_message.
            H::FolderCreate { .. }
            | H::RepoClone { .. }
            | H::RepoCloneable { .. }
            | H::RepoRegister { .. }
            | H::RepoUnregister { .. }
            | H::SessionFork { .. }
            | H::SessionHistory { .. }
            | H::SessionResume { .. }
            | H::SessionSwitchAccount { .. }
            | H::SessionWake { .. } => return,
            // Answered by on_busy_message.
            H::SessionInterrupt { .. } | H::SessionStopTask { .. } | H::PermissionAnswer { .. } => return,
            // Answered by on_account_message.
            H::AccountLoginStart { .. }
            | H::AccountLoginCode { .. }
            | H::AccountLoginCancel { .. }
            | H::AccountLogout { .. }
            | H::AccountDefaultSet { .. }
            | H::AccountApiAdd { .. } => return,
            // Answered by on_setup_message.
            H::SetupGet { .. }
            | H::SetupInstall { .. }
            | H::SetupGit { .. }
            | H::SetupGithubLogin { .. }
            | H::SetupGithubLoginCancel { .. } => return,
            // Answered by on_automation_message.
            H::AutomationSet { .. }
            | H::AutomationRuns { .. }
            | H::AutomationCreate { .. }
            | H::AutomationEdit { .. }
            | H::AutomationRemove { .. }
            | H::AutomationRun { .. }
            | H::AutomationChat { .. } => return,
            // Answered by on_screen_message.
            H::ScreenResult { .. } | H::Senju { .. } | H::ScreenGrant { .. } | H::ScreenRevoke { .. } => return,
            // Answered by on_browser_message.
            H::BrowserOpen { .. }
            | H::BrowserClose { .. }
            | H::BrowserShow { .. }
            | H::BrowserResize { .. }
            | H::BrowserTabAdd { .. }
            | H::BrowserTabClose { .. }
            | H::BrowserTabSelect { .. }
            | H::BrowserNavigate { .. }
            | H::BrowserHistory { .. }
            | H::BrowserInput { .. }
            | H::BrowserFrameAck { .. }
            | H::BrowserElementGet { .. }
            | H::BrowserElementReveal { .. }
            | H::BrowserMarksSet { .. }
            | H::BrowserConsoleGet { .. }
            | H::BrowserSelectionGet { .. }
            | H::BrowserSelectChoose { .. }
            | H::BrowserPortsGet { .. }
            | H::BrowserDataClear { .. }
            | H::BrowserControl { .. }
            | H::BrowserInstall { .. }
            | H::BrowserRefused { .. } => return,
            // Answered by on_html_message.
            H::HtmlOpen { .. }
            | H::HtmlClose { .. }
            | H::HtmlShow { .. }
            | H::HtmlLayout { .. }
            | H::HtmlPageSelect { .. }
            | H::HtmlReload { .. }
            | H::HtmlTheme { .. }
            | H::HtmlInput { .. }
            | H::HtmlFrameAck { .. }
            | H::HtmlSelectionGet { .. }
            | H::HtmlSelectChoose { .. }
            | H::HtmlSourceGet { .. }
            | H::HtmlRefused { .. } => return,
            // Answered by on_monitor_message.
            H::MonitorSet { .. } => return,
            // Answered by on_view_message.
            H::PluginViewRender { .. }
            | H::PluginViewContributions { .. }
            | H::PluginViewEvent { .. }
            | H::PluginViewClose { .. }
            | H::PluginAssetGet { .. }
            | H::MachineName { .. }
            | H::PluginSharedResult { .. }
            | H::PluginHubResult { .. } => return,
            // launch.defaults, agent.defaults, orchestration.settings, app.features and worktree.name.result are
            // launch.rs's.
            H::Welcome
            | H::LaunchDefaults { .. }
            | H::AgentDefaults { .. }
            | H::OrchestrationSettings { .. }
            | H::AppFeatures { .. }
            | H::WorktreeNameResult { .. }
            | H::Unrecognized => return,
        };
        self.hub.send(reply);
    }
}

/// The plugins' daemon parts and the hooks' relay, which asks them about a session that stopped. They reach the daemon
/// through `me` (its sessions and folders).
fn plugin_parts(
    cfg: &DaemonConfig,
    hub: &Hub,
    me: &Arc<std::sync::OnceLock<std::sync::Weak<Daemon>>>,
) -> (Arc<PluginRunner>, Arc<HookRelay>) {
    let daemon = {
        let me = me.clone();
        move || me.get().and_then(std::sync::Weak::upgrade)
    };
    let github = Arc::new(GitHubProxy::new(cfg.gh_bin.clone()));
    // The components of plugin API 2: they tell what runs through the runner, made after them.
    let runner: Arc<std::sync::OnceLock<std::sync::Weak<PluginRunner>>> = Arc::new(std::sync::OnceLock::new());
    let wasm = crate::wasm_plugins::WasmPlugins::new(crate::wasm_plugins::WasmOptions {
        // Not a plugin's id (which starts with a letter): daemon.js's versions are kept beside it.
        cache_dir: cfg.plugin_cache_dir.join("_components"),
        data_dir: cfg.plugin_data_dir.clone(),
        machine: MachineWire {
            id: cfg.machine_id.clone(),
            name: gasho_os::machine::hostname(),
        },
        send: {
            let hub = hub.clone();
            Arc::new(move |m| hub.send(m))
        },
        fetch: crate::wasm_plugins::http_fetch(&cfg.hub_url, cfg.machine_id.clone(), cfg.token.clone()),
        host: Arc::new(wasm_parts::DaemonParts {
            me: me.clone(),
            hub: hub.clone(),
            machine: cfg.machine_id.clone(),
        }),
        github: github.clone(),
        attachments: crate::wasm_plugins::Attachments::new(github.clone()),
        // Not a plugin's id either.
        assets: crate::wasm_plugins::Assets::new(cfg.plugin_cache_dir.join("_images")),
        changed: {
            let runner = runner.clone();
            Arc::new(move || {
                if let Some(r) = runner.get().and_then(std::sync::Weak::upgrade) {
                    r.status(false);
                }
            })
        },
    });
    let plugins = PluginRunner::new(PluginOptions {
        cache_dir: cfg.plugin_cache_dir.clone(),
        data_dir: cfg.plugin_data_dir.clone(),
        machine: MachineWire {
            id: cfg.machine_id.clone(),
            name: gasho_os::machine::hostname(),
        },
        send: {
            let hub = hub.clone();
            Arc::new(move |m| hub.send(m))
        },
        session: {
            let daemon = daemon.clone();
            Arc::new(move |id| {
                let d = daemon();
                Box::pin(async move { d?.plugin_session(&id).await })
            })
        },
        run: {
            let daemon = daemon.clone();
            Arc::new(move |id| {
                let d = daemon();
                Box::pin(async move {
                    match d {
                        Some(d) => d.plugin_run(&id),
                        None => Err(crate::plugin_runs::STOPPED.into()),
                    }
                })
            })
        },
        folders: {
            let daemon = daemon.clone();
            Arc::new(move || {
                daemon()
                    .map(|d| d.state.lock().unwrap().folders.clone())
                    .unwrap_or_default()
            })
        },
        github: github.clone(),
        enabled: cfg.run_plugins,
        wasm: Some(wasm),
    });
    let _ = runner.set(Arc::downgrade(&plugins));
    let hook_relay = HookRelay::new(
        {
            let hub = hub.clone();
            Arc::new(move |event| hub.send(DaemonToHub::Hook { event }))
        },
        {
            let p = plugins.clone();
            Arc::new(move || p.hears_session_stop())
        },
        {
            let p = plugins.clone();
            Arc::new(move |id: String| {
                let p = p.clone();
                Box::pin(async move { p.session_stop(&id).await })
            })
        },
    );
    (plugins, hook_relay)
}

fn spawn<F, Fut>(d: &Arc<Daemon>, f: F)
where
    F: FnOnce(Arc<Daemon>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(f(d.clone()));
}

/// Runs `f` every `period`, the first time after one period (setInterval).
fn every<F, Fut>(d: &Arc<Daemon>, period: Duration, f: F)
where
    F: Fn(Arc<Daemon>) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let d = d.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            tokio::spawn(f(d.clone()));
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use serde_json::json;

    use super::trial::tests::{last_of, make};

    // A periodic read of the registered repositories that takes long (here, it waits for their list) is not run again
    // over itself: the next ones are skipped until it ends.
    #[tokio::test]
    async fn a_periodic_read_of_the_repositories_is_skipped_while_the_last_one_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (d, _sent) = make(dir.path());
        let held = d.registered.lock().await;
        let first = tokio::spawn({
            let d = d.clone();
            async move { d.refresh_repos_periodic().await }
        });
        while !d.repos_periodic.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        for _ in 0..3 {
            let skipped = tokio::time::timeout(Duration::from_secs(5), d.refresh_repos_periodic()).await;
            assert_eq!(skipped, Ok(false));
        }
        assert!(!first.is_finished());
        drop(held);
        assert!(first.await.unwrap());
        assert!(!d.repos_periodic.load(Ordering::SeqCst));
        assert!(d.refresh_repos_periodic().await);
    }

    // 4rtofl/Gasho.Epic#1082: who waited for a read of the repositories (the removal of a worktree, before it sends
    // worktree.removed) finds them told, also when another read began meanwhile.
    #[tokio::test]
    async fn the_repositories_are_told_once_read_also_when_another_read_began_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let held = d.registered.lock().await;
        let [first, second] = [(); 2].map(|()| {
            let d = d.clone();
            tokio::spawn(async move { d.refresh_repos().await })
        });
        while d.repos_read.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        drop(held);
        first.await.unwrap();
        assert_eq!(last_of(&mut sent, "repos")["repos"], json!([]));
        second.await.unwrap();
    }
}
