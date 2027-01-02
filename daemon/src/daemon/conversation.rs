// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conversations of the sessions (the parts of daemon.ts that #3 moves): each session's transcript is followed,
// what it says goes into the session (title, branch, PRs, model, effort, background work, …), what is appended is
// sent as transcript.append, and the Gasho screen reads it a page at a time (transcript.get). The tokens of the
// sessions started from Gasho are counted from their transcripts, and the tokens per day kept and told (token.days).
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gasho_protocol::{
    AgentStatus, DaemonToHub, EffortLevel, Int, SessionInfo, SessionStatus, TranscriptEntry, TranscriptTurn,
};
use indexmap::IndexMap;
use serde_json::Value;

use super::Daemon;
use crate::agy_usage::AgyUsageCache;
use crate::claude_tmp::{session_of_tmp_file, uid};
use crate::config::DaemonConfig;
use crate::plan_usage::PlanUsageReader;
use crate::screen::PLAN;
use crate::sessions::{AgentRow, RegistryInfo, map_status};
use crate::token_days::TokenDays;
use crate::tokens::TokenCounter;
use crate::transcript::{
    ClaudeState, TranscriptMeta, TranscriptTail, append_batches, find_transcript, follow_transcript, may_run,
    running_tasks, scratchpads_in,
};
use crate::turn_titles::TurnTitles;
use crate::util::now_ms;

/// How long after a hook its session's transcript is read: Claude Code writes the prompt about 120 ms after the
/// UserPromptSubmit, and the answer about 80 ms after the Stop, so a read sooner finds nothing new.
const READ_AFTER_HOOK: Duration = Duration::from_millis(200);
/// A read after a hook that finds another read running tries again this soon, this many times at most (a second).
const POLL_RETRY: Duration = Duration::from_millis(50);
const POLL_TRIES: usize = 20;
/// An idle session's tokens are counted again after this long (a working one at every refresh, and once it stops).
const TOKENS_IDLE_MS: i64 = 30_000;
/// The tokens per day are told to the Gasho server and saved at most this often.
const TOKEN_DAYS_EVERY_MS: i64 = 60_000;
/// A session without a transcript has every folder of ~/.claude/projects looked in for it at most this often (the
/// folder Claude Code makes of its folder, and the one its hooks name, at every read of its state).
const SEARCH_EVERY: Duration = Duration::from_secs(30);

/// What a conversation says that hibernating a session needs (see Daemon::conversation_state).
pub(crate) struct ConversationState {
    pub has_transcript: bool,
    pub transcript: Option<PathBuf>,
    pub claude_status: Option<String>,
    pub claude_at: Option<f64>,
    pub question: bool,
    pub scheduled_at: Option<i64>,
    pub named_model: Option<String>,
    pub banner_model: Option<String>,
}

/// What the daemon keeps of a session's conversation (the transcript fields of Tracked in daemon.ts).
#[derive(Default)]
pub(super) struct Conversation {
    pub(super) transcript: Option<PathBuf>,
    pub(super) tail: Option<TranscriptTail>,
    pub(super) meta: TranscriptMeta,
    /// The transcript did not exist yet when the session was first seen (Claude Code writes it on the first message).
    saw_without_transcript: bool,
    /// When every folder of ~/.claude/projects was last looked in for the transcript (see SEARCH_EVERY).
    searched_at: Option<Instant>,
    /// Hibernated, its Claude Code has ended, and its transcript was read since: none writes it until it comes back.
    read_asleep: bool,
    /// Hibernated, its tokens were all counted since: they are not counted again until it comes back.
    counted_asleep: bool,
    /// Claude Code's own state of the session, as its registry has it, else as its list does.
    claude: ClaudeState,
    /// Sessions started from Gasho: the tokens they used, and when they were last counted.
    tokens: Option<TokenCounter>,
    tokens_at: Option<i64>,
    /// It has stopped working since they were counted: its last reply, written just before, is counted without
    /// waiting.
    tokens_due: bool,
    /// Its state when the tokens were last looked at (to see it stop working).
    status: Option<SessionStatus>,
    /// Sessions started from Gasho: the model in Claude Code's welcome banner, until the transcript records one.
    banner_model: Option<String>,
    /// Sessions started from Gasho: the effort level last shown above the prompt box. Claude Code shows it only for a
    /// while, and the transcript records none before the first message.
    shown_effort: Option<EffortLevel>,
    /// Sessions started from Gasho: whether ultracode was last shown on, above the prompt box or in the rule above it.
    shown_ultracode: Option<bool>,
    /// Sessions started (or brought back) from Gasho with `--effort`: that level, until the transcript or the screen
    /// says one. Claude Code shows it nowhere before the first message once the line above the prompt box is gone.
    launch_effort: Option<EffortLevel>,
    /// How many outputs of /fast in the transcript the session's `fast` was set from (TranscriptMeta::fast_records):
    /// the status line and the screen can tell of a later change, so a record already applied is not applied again.
    fast_applied: i64,
    /// How many outputs of /effort ultracode in the transcript the session's `ultracode` was set from
    /// (TranscriptMeta::ultracode_records), as `fast_applied`.
    ultracode_applied: i64,
}

pub(super) type Shared = Arc<tokio::sync::Mutex<Conversation>>;

/// What the daemon keeps for the conversations, the tokens and the plan's usage.
pub(super) struct Reading {
    conversations: Mutex<HashMap<String, Shared>>,
    pub(super) token_days: Mutex<TokenDays>,
    token_days_at: Mutex<i64>,
    /// Reads the Claude.ai plan's usage limits with Claude Code's get_usage (usage.get).
    pub(super) plan_usage: PlanUsageReader,
    /// What `agy usage` last told of each account of Antigravity (usage.get with agent antigravity).
    pub(super) agy_usage: AgyUsageCache,
    /// The titles of the turns (session-paging).
    pub(super) turn_titles: TurnTitles,
    /// Held while a turn is told, from reading its title (see tell_turn).
    telling: Mutex<()>,
    polling: AtomicBool,
    /// The sessions whose transcript is to be read soon after a hook, with when their last hook came (see
    /// read_after_hook).
    read_due: Mutex<HashMap<String, tokio::time::Instant>>,
    /// The transcripts that the hooks of the sessions not yet following one name (see note_transcript_path).
    named: Mutex<HashMap<String, PathBuf>>,
    /// The permission mode that the hooks of each session named last (see note_permission_mode).
    modes: Mutex<HashMap<String, String>>,
    /// The sessions whose transcript is read for the first time, without their conversation's lock (see follow), each
    /// with what tells the end of that read (the channel closes).
    first_reads: Mutex<HashMap<String, tokio::sync::watch::Receiver<()>>>,
}

impl Reading {
    pub(super) fn new(cfg: &DaemonConfig) -> Self {
        Reading {
            conversations: Mutex::new(HashMap::new()),
            token_days: Mutex::new(TokenDays::new(cfg.state_dir.join("token-days.json"))),
            token_days_at: Mutex::new(0),
            // In the plugins' data folder, where no Claude Code is taken for a session; "_" keeps it apart from a
            // plugin's own.
            plan_usage: PlanUsageReader::new(cfg.claude_bin.clone(), cfg.plugin_data_dir.join("_usage")),
            agy_usage: AgyUsageCache::default(),
            turn_titles: TurnTitles::new(
                cfg.claude_bin.clone(),
                cfg.state_dir.join("turn-titles"),
                cfg.plugin_data_dir.join("_titles"),
            ),
            telling: Mutex::new(()),
            polling: AtomicBool::new(false),
            read_due: Mutex::new(HashMap::new()),
            named: Mutex::new(HashMap::new()),
            modes: Mutex::new(HashMap::new()),
            first_reads: Mutex::new(HashMap::new()),
        }
    }

    pub(super) fn get(&self, id: &str) -> Option<Shared> {
        self.conversations.lock().unwrap().get(id).cloned()
    }

    /// Whether the session's transcript is being read for the first time (see follow).
    pub(super) fn first_reading(&self, id: &str) -> bool {
        self.first_reads.lock().unwrap().contains_key(id)
    }

    /// What tells the end of the first read of the session's transcript, while one runs.
    fn first_read_of(&self, id: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        self.first_reads.lock().unwrap().get(id).cloned()
    }
}

/// The first read of a session's transcript, made without its conversation's lock (see follow): the session is one
/// being read until this is dropped, at the end of the read (or when it is given up), and those that wait are told.
struct FirstRead {
    daemon: Arc<Daemon>,
    id: String,
    _ended: tokio::sync::watch::Sender<()>,
}

impl Drop for FirstRead {
    fn drop(&mut self) {
        // Before the channel closes: those it wakes find the session read.
        self.daemon.reading.first_reads.lock().unwrap().remove(&self.id);
    }
}

/// Claude Code's own state of a session: its registry's, else its list's.
pub(super) fn claude_state(row: &AgentRow, reg: Option<&RegistryInfo>) -> ClaudeState {
    reg.and_then(registry_state).unwrap_or_else(|| ClaudeState {
        status: serde_json::to_value(map_status(row))
            .ok()
            .and_then(|v| v.as_str().map(str::to_string)),
        at: None,
    })
}

/// Claude Code's own state of a session as its registry has it, if it has one.
pub(super) fn registry_state(reg: &RegistryInfo) -> Option<ClaudeState> {
    let status = reg.status.clone().filter(|s| !s.is_empty())?;
    Some(ClaudeState {
        status: Some(status),
        at: reg.status_at,
    })
}

/// What the transcript says of the session (applyMeta), with what the screen of a session started from Gasho showed
/// where the transcript says nothing yet.
fn apply_meta(info: &mut SessionInfo, c: &mut Conversation) {
    let meta = &c.meta;
    info.title = meta.title.clone();
    info.git_branch = meta.git_branch.clone();
    info.pr_links = meta.pr_links.clone();
    info.cost_usd = meta.cost_usd;
    info.last_activity_at = meta.last_activity_at.map(Int);
    info.model = meta.model.clone().or_else(|| c.banner_model.clone());
    info.effort = meta.effort.or(c.shown_effort).or(c.launch_effort);
    // The transcript's ultracode only once it records a switch not yet applied: between them, and in a transcript that
    // records none, what the screen showed stays. Each read of the transcript and of the screen would otherwise put back
    // its own value, and a list that changes every time is sent every time (4rtofl/Gasho.Epic#639).
    if meta.ultracode_records != c.ultracode_applied || info.ultracode.is_none() {
        c.ultracode_applied = meta.ultracode_records;
        info.ultracode = meta.ultracode.or(c.shown_ultracode);
    }
    if meta.fast_records != c.fast_applied {
        c.fast_applied = meta.fast_records;
        if meta.fast.is_some() {
            info.fast = meta.fast;
        }
    }
}

/// The background work still running (applyTasks); returns whether that changed.
fn apply_tasks(info: &mut SessionInfo, c: &Conversation) -> bool {
    let running = running_tasks(&c.meta.background.list(), &c.claude, info.started_at);
    let before = info.background.take();
    info.background = (!running.is_empty()).then_some(running);
    info.background != before
}

impl Daemon {
    /// The sessions whose temporary folder holds a file that the conversation of a session this daemon
    /// follows shows (a fork's conversation still names the files of the one it was forked from), but `except`'s own.
    pub(crate) async fn tmp_shown_by_others(&self, except: Option<&str>) -> HashSet<String> {
        let tracked: Vec<String> = self.state.lock().unwrap().tracked.keys().cloned().collect();
        let mut shown = HashSet::new();
        for id in tracked.iter().filter(|id| Some(id.as_str()) != except) {
            let Some(shared) = self.reading.get(id) else {
                continue;
            };
            let c = self.read_conversation(id, &shared).await;
            for file in c.meta.sent_files.iter().flatten() {
                if let Some(of) = session_of_tmp_file(file, uid()) {
                    shown.insert(of.to_string());
                }
            }
        }
        shown
    }

    /// The temporary folders (as session_of_tmp_file names them) of the scratchpads that the transcripts of the
    /// sessions this daemon follows, hibernated ones too, name: every one their Claude Code has had, started again or
    /// woken. A fork's transcript names those of the one it was forked from. A transcript not being read is looked
    /// through for the lines that name one (scratchpads_in).
    pub(crate) async fn tmp_of_tracked_scratchpads(&self) -> HashSet<String> {
        let tracked: Vec<String> = self.state.lock().unwrap().tracked.keys().cloned().collect();
        let mut named = HashSet::new();
        for id in &tracked {
            let read = match self.reading.get(id) {
                Some(shared) => {
                    let c = self.read_conversation(id, &shared).await;
                    c.transcript.is_some().then(|| c.meta.scratchpads.clone())
                }
                None => None,
            };
            let scratchpads = match read {
                Some(s) => s,
                None => match find_transcript(&self.cfg.claude_dir, id).await {
                    Some(file) => scratchpads_in(&file).await,
                    None => continue,
                },
            };
            for dir in &scratchpads {
                if let Some(of) = session_of_tmp_file(dir, uid()) {
                    named.insert(of.to_string());
                }
            }
        }
        named
    }

    fn conversation(&self, id: &str) -> Shared {
        self.reading
            .conversations
            .lock()
            .unwrap()
            .entry(id.into())
            .or_default()
            .clone()
    }

    /// A session's conversation, once the first read of its transcript, if one runs, has ended (see follow).
    pub(super) async fn read_conversation<'a>(
        &self,
        id: &str,
        shared: &'a Shared,
    ) -> tokio::sync::MutexGuard<'a, Conversation> {
        loop {
            let c = shared.lock().await;
            // Looked at with the conversation's lock: a read begins and ends with it.
            let Some(mut ended) = self.reading.first_read_of(id) else {
                return c;
            };
            drop(c);
            let _ = ended.changed().await;
        }
    }

    /// A hook names the session's transcript (`transcript_path`; SessionStart's too): looked at first while the session
    /// follows none. Only one in ~/.claude/projects, named after the session, as find_transcript would find.
    pub(super) fn note_transcript_path(&self, payload: &Value) {
        let text = |key| payload.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        let (Some(id), Some(path)) = (text("session_id"), text("transcript_path")) else {
            return;
        };
        let path = PathBuf::from(path);
        let projects = self.cfg.claude_dir.join("projects");
        let name = format!("{id}.jsonl");
        if path.file_name().and_then(|n| n.to_str()) != Some(name.as_str())
            || path.parent().and_then(|p| p.parent()) != Some(projects.as_path())
        {
            return;
        }
        if self.reading.first_reading(id) {
            return;
        }
        if let Some(shared) = self.reading.get(id)
            && shared.try_lock().is_ok_and(|c| c.transcript.is_some())
        {
            return;
        }
        self.reading.named.lock().unwrap().insert(id.into(), path);
    }

    /// A hook names the session's permission mode (`permission_mode`; not every event does, StopFailure for one). One
    /// that fires in a subagent (`agent_id`) names that of the subagent.
    pub(super) fn note_permission_mode(self: &Arc<Self>, payload: &Value) {
        let text = |key| payload.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        if let (Some(id), Some(mode), None) = (text("session_id"), text("permission_mode"), text("agent_id")) {
            let before = self.reading.modes.lock().unwrap().insert(id.into(), mode.into());
            self.note_plan(id, mode, before.as_deref());
        }
    }

    /// A session started from Gasho is in the permission mode `mode`, as a hook of its or its screen says, and was in
    /// `before` as far as its hooks said: whether that is plan mode shows (SessionInfo.plan), and the mode to go back to
    /// is kept while it is.
    pub(crate) fn note_plan(self: &Arc<Self>, id: &str, mode: &str, before: Option<&str>) {
        let on = mode == PLAN;
        let kept = {
            let mut mg = self.managed();
            let Some(m) = mg.get_mut(id) else { return };
            let kept = m.before_plan.clone();
            if !on {
                m.before_plan = None;
            } else if kept.is_none() {
                // "default" is the hooks' name for manual mode.
                m.before_plan = before
                    .filter(|b| *b != PLAN)
                    .map(|b| if b == "default" { "manual" } else { b }.into());
            }
            m.before_plan != kept
        };
        if kept {
            super::spawn(self, |d| async move { d.save_managed().await });
        }
        let shown = on.then_some(true);
        let changed = self
            .state
            .lock()
            .unwrap()
            .tracked
            .get_mut(id)
            .is_some_and(|i| std::mem::replace(&mut i.plan, shown) != shown);
        if changed {
            self.schedule_emit();
        }
    }

    /// The permission mode that the hooks of the session named last, since gasho-daemon started.
    pub(crate) fn mode_in_hooks(&self, id: &str) -> Option<String> {
        self.reading.modes.lock().unwrap().get(id).cloned()
    }

    /// Where the transcript of a session that follows none is now: the file its hooks named, that of the folder Claude
    /// Code makes of the session's folder, and, at most every SEARCH_EVERY, any folder of ~/.claude/projects.
    async fn look_for_transcript(&self, id: &str, c: &mut Conversation) -> Option<PathBuf> {
        let named = self.reading.named.lock().unwrap().get(id).cloned();
        let cwd = self.state.lock().unwrap().tracked.get(id).map(|i| i.cwd.clone());
        let usual = cwd.filter(|c| !c.is_empty()).map(|cwd| {
            self.cfg
                .claude_dir
                .join("projects")
                .join(crate::history::project_dir_name(&cwd))
                .join(format!("{id}.jsonl"))
        });
        for file in named.into_iter().chain(usual) {
            if tokio::fs::metadata(&file).await.is_ok_and(|m| m.is_file()) {
                return Some(file);
            }
        }
        if c.searched_at.is_some_and(|at| at.elapsed() < SEARCH_EVERY) {
            return None;
        }
        c.searched_at = Some(Instant::now());
        find_transcript(&self.cfg.claude_dir, id).await
    }

    /// The transcript of a session of Claude Code, once there is one.
    pub(super) async fn transcript_file(&self, id: &str) -> Option<PathBuf> {
        let shared = self.conversation(id);
        let mut c = self.read_conversation(id, &shared).await;
        match &c.transcript {
            Some(file) => Some(file.clone()),
            None => self.look_for_transcript(id, &mut c).await,
        }
    }

    /// Follows a session's transcript, once there is one, and takes what it says (the transcript part of update). Returns
    /// once it is read: the first read of a long conversation takes seconds, without the conversation's lock (see
    /// follow_with).
    pub(crate) async fn follow(self: &Arc<Self>, id: &str, claude: ClaudeState) {
        self.follow_with(id, claude, true).await;
    }

    /// As follow. The first read of a transcript is made without the conversation's lock: what else reads the
    /// conversation meanwhile does not wait for it (the states of the sessions, their tokens), or waits for its end
    /// (a page, a follow that `wait`s). A follow that does not `wait` gives that read its state and returns, and one
    /// that would begin it has it made beside it. One read at a time: a follow that comes meanwhile does not read the
    /// transcript again.
    pub(super) async fn follow_with(self: &Arc<Self>, id: &str, claude: ClaudeState, wait: bool) {
        let shared = self.conversation(id);
        let mut c = if wait {
            self.read_conversation(id, &shared).await
        } else {
            shared.lock().await
        };
        c.claude = claude;
        if self.reading.first_reading(id) {
            // The read takes this state when it is done.
            return;
        }
        if c.transcript.is_none() {
            let found = self.look_for_transcript(id, &mut c).await;
            if found.is_some() {
                self.reading.named.lock().unwrap().remove(id);
            }
            match found {
                None => c.saw_without_transcript = true,
                Some(found) if c.saw_without_transcript => {
                    // Written after it was first seen: streamed from the start, so that browsers that loaded the (then
                    // empty) conversation receive the first messages too.
                    c.transcript = Some(found.clone());
                    c.meta = TranscriptMeta::default();
                    c.tail = Some(TranscriptTail::new(found));
                }
                Some(found) => {
                    let (tx, rx) = tokio::sync::watch::channel(());
                    self.reading.first_reads.lock().unwrap().insert(id.into(), rx);
                    let read = FirstRead {
                        daemon: self.clone(),
                        id: id.into(),
                        _ended: tx,
                    };
                    drop(c);
                    if wait {
                        self.first_read(id, &shared, found, read).await;
                    } else {
                        let (id, shared) = (id.to_string(), shared.clone());
                        super::spawn(self, move |d| async move {
                            d.first_read(&id, &shared, found, read).await;
                            // A session first seen is sent once it is read (emit_sessions).
                            d.emit_sessions();
                        });
                    }
                    return;
                }
            }
        }
        self.take_conversation(id, c).await;
    }

    /// The first read of a session's transcript (see follow_with): the conversation is locked only to take what it says.
    async fn first_read(self: &Arc<Self>, id: &str, shared: &Shared, found: PathBuf, read: FirstRead) {
        let (tail, meta) = follow_transcript(found.clone()).await;
        let mut c = shared.lock().await;
        c.transcript = Some(found);
        c.meta = meta;
        c.tail = Some(tail);
        // A hook may have named it meanwhile.
        self.reading.named.lock().unwrap().remove(id);
        let remembered = self.apply_conversation(id, &mut c);
        // With the conversation's lock: what waited for the read finds it taken.
        drop(read);
        drop(c);
        if let Some((effort, scheduled_at)) = remembered {
            self.remember(id, effort, scheduled_at).await;
        }
    }

    /// What the conversation says goes into the session.
    async fn take_conversation(&self, id: &str, mut c: tokio::sync::MutexGuard<'_, Conversation>) {
        let remembered = self.apply_conversation(id, &mut c);
        drop(c);
        if let Some((effort, scheduled_at)) = remembered {
            self.remember(id, effort, scheduled_at).await;
        }
    }

    /// Puts what the conversation says into the session; returns what is to be remembered of it (None: the session is
    /// not tracked).
    fn apply_conversation(&self, id: &str, c: &mut Conversation) -> Option<(Option<EffortLevel>, Option<i64>)> {
        let remembered = (c.meta.effort, c.meta.scheduled_at);
        let mut s = self.state.lock().unwrap();
        let info = s.tracked.get_mut(id)?;
        if info.bridge_session_id.is_none() {
            info.bridge_session_id = c.meta.bridge_session_id.clone();
        }
        apply_meta(info, c);
        self.note_asked(id, &c.meta);
        // What Claude Code's state, as just read, says has ended is forgotten for good (only with the time it was
        // written: work recorded since is not for that state to judge).
        let started_at = info.started_at;
        let claude = c.claude.clone();
        if claude.at.is_some() {
            c.meta.background.settle(|x| may_run(x, &claude, started_at));
        }
        apply_tasks(info, c);
        Some(remembered)
    }

    /// The sessions that ended: their conversations are dropped, and what they wrote since they were last counted is
    /// counted (their days stay after they are gone).
    pub(super) async fn forget_conversations(&self) {
        let tracked: Vec<String> = self.state.lock().unwrap().tracked.keys().cloned().collect();
        {
            // `claude agents` may leave out one that runs on. Without its hooks' mode, only what its transcript noted
            // would tell how far a subtask of it may go, which may be further.
            let managed = self.managed();
            let mut modes = self.reading.modes.lock().unwrap();
            modes.retain(|id, _| tracked.contains(id) || managed.has(id));
        }
        let gone: Vec<(String, Shared)> = {
            let mut all = self.reading.conversations.lock().unwrap();
            let ids: Vec<String> = all.keys().filter(|id| !tracked.contains(id)).cloned().collect();
            self.reading.named.lock().unwrap().retain(|id, _| tracked.contains(id));
            ids.into_iter()
                .filter_map(|id| all.remove(&id).map(|c| (id, c)))
                .collect()
        };
        for (id, shared) in gone {
            let mut c = shared.lock().await;
            if let Some(tokens) = c.tokens.as_mut() {
                self.count_last_tokens(&id, tokens).await;
            }
        }
    }

    /// After a hook that Claude Code follows with a write to the session's transcript (the prompt sent, a tool's result,
    /// the answer), what was appended is sent READ_AFTER_HOOK later instead of at the next second. The session's hooks
    /// that come before that read are not given reads of their own: once it is done, the transcript is read once more
    /// READ_AFTER_HOOK after the last of them (say the answer's Stop came 150 ms after a PostToolUse, and the answer is
    /// written after the read for the PostToolUse).
    pub(super) fn read_after_hook(self: &Arc<Self>, event: &str, session_id: &str) {
        if !matches!(
            event,
            "UserPromptSubmit" | "PostToolUse" | "PostToolUseFailure" | "Stop"
        ) {
            return;
        }
        let now = tokio::time::Instant::now();
        if self
            .reading
            .read_due
            .lock()
            .unwrap()
            .insert(session_id.into(), now)
            .is_some()
        {
            return;
        }
        let id = session_id.to_string();
        super::spawn(self, move |d| async move {
            let mut read_for = now;
            loop {
                tokio::time::sleep_until(read_for + READ_AFTER_HOOK).await;
                // Only this session's: while another read runs (of all of them, or of another session's), it is read
                // once that has ended.
                let only = HashSet::from([id.clone()]);
                for _ in 0..POLL_TRIES {
                    if d.poll_tails_of(Some(&only)).await {
                        break;
                    }
                    tokio::time::sleep(POLL_RETRY).await;
                }
                let mut due = d.reading.read_due.lock().unwrap();
                match due.get(&id) {
                    Some(&last) if last > read_for => read_for = last,
                    _ => {
                        due.remove(&id);
                        return;
                    }
                }
            }
        });
    }

    /// Sends what was appended to the transcripts (every second, and after some hooks: read_after_hook), and what that
    /// says of the sessions.
    pub(crate) async fn poll_tails(self: &Arc<Self>) {
        self.poll_tails_of(None).await;
    }

    /// As poll_tails, of `only`'s sessions (None: all of them). A hibernated session's transcript is read once its
    /// Claude Code has ended (what it wrote last), and not again until it comes back: nothing writes it meanwhile. One
    /// opened outside Gasho and kept for the inputs waiting for it is read on, as that Claude Code writes it.
    /// Returns whether it read them: not while another read runs.
    pub(crate) async fn poll_tails_of(self: &Arc<Self>, only: Option<&HashSet<String>>) -> bool {
        if self.reading.polling.swap(true, Ordering::SeqCst) {
            return false;
        }
        let all: Vec<(String, Shared)> = self
            .reading
            .conversations
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| super::reads(only, k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let sleeping = self.sleeping();
        let mut changed = false;
        let mut remembered = Vec::new();
        // What each transcript read says of the session's name (see after_tail).
        let mut naming = Vec::new();
        for (id, shared) in all {
            // One being opened (or read for a page) is looked at the next time.
            if self.reading.first_reading(&id) {
                continue;
            }
            let Ok(mut guard) = shared.try_lock() else { continue };
            let c = &mut *guard;
            let asleep = sleeping.contains(&id);
            if asleep && c.read_asleep {
                continue;
            }
            c.read_asleep = asleep;
            let Some(tail) = c.tail.as_mut() else { continue };
            let mut appended = false;
            let hub = &self.hub;
            let named = c.meta.custom_title.clone();
            let turns_before = tail.turns().len();
            tail.read(&mut c.meta, |meta, mut entries| {
                self.note_prompts(&id, &entries);
                meta.cards.attach(&mut entries);
                for batch in append_batches(entries, None) {
                    hub.send(DaemonToHub::TranscriptAppend {
                        session_id: id.clone(),
                        entries: batch,
                    });
                }
                appended = true;
            })
            .await;
            // A turn that began is told after the entries it begins with (a transcript read again from its start
            // begins them all again).
            let began = tail
                .turns()
                .get(turns_before.min(tail.turns().len())..)
                .unwrap_or_default();
            if !began.is_empty() {
                for turn in self.titled(&id, began) {
                    hub.send(DaemonToHub::TranscriptTurn {
                        session_id: id.clone(),
                        turn,
                    });
                }
            }
            naming.push((
                id.clone(),
                c.meta.custom_title != named,
                c.meta.custom_title.clone(),
                c.meta.title.clone(),
            ));
            if appended {
                self.note_asked(&id, &c.meta);
            }
            let mut s = self.state.lock().unwrap();
            let Some(info) = s.tracked.get_mut(&id) else { continue };
            // Background work can start or end without an entry to show (Claude Code queues its notice first).
            if apply_tasks(info, c) {
                changed = true;
            }
            if appended {
                apply_meta(info, c);
                remembered.push((id.clone(), c.meta.effort, c.meta.scheduled_at));
                changed = true;
            }
        }
        for (id, effort, scheduled_at) in remembered {
            self.remember(&id, effort, scheduled_at).await;
        }
        for (id, named, custom_title, title) in naming {
            if self.after_tail(&id, named, custom_title, title).await {
                changed = true;
            }
        }
        if changed {
            self.emit_sessions();
        }
        self.reading.polling.store(false, Ordering::SeqCst);
        true
    }

    /// Answers transcript.get with a page of the conversation.
    pub(super) async fn send_transcript_page(
        &self,
        request_id: String,
        session_id: String,
        before: Option<Int>,
        limit: Int,
        turns: bool,
    ) {
        let reply = |entries, start, total, error: Option<String>| DaemonToHub::TranscriptPage {
            request_id: request_id.clone(),
            session_id: session_id.clone(),
            entries,
            start: Int(start),
            total: Int(total),
            error,
            turns: None,
        };
        // The turns are told only to a screen that asks for them.
        // A conversation without a transcript yet (a session just started) has no turn: an empty list, which the screen
        // pages and adds the turns told later to. Without one, it would show the conversation as a whole.
        let empty = || DaemonToHub::TranscriptPage {
            request_id: request_id.clone(),
            session_id: session_id.clone(),
            entries: Vec::new(),
            start: Int(0),
            total: Int(0),
            error: None,
            turns: turns.then(Vec::new),
        };
        // A session whose conversation is not followed yet may be one the first refresh has not reached: answered now,
        // it would be not found, or empty.
        if self.reading.get(&session_id).is_none() {
            self.first_refresh().await;
        }
        // Codex's sessions are read in codex.rs.
        if !self.state.lock().unwrap().tracked.contains_key(&session_id) {
            self.hub.send(reply(Vec::new(), 0, 0, Some("session not found".into())));
            return;
        }
        // With the mock agents on only: an older page that a mock made fail (mock_agents.rs).
        if before.is_some()
            && let Some(home) = &self.cfg.mock_home
            && let Some(e) = crate::mock_agents::take_older_page_error(home, &session_id)
        {
            self.hub.send(reply(Vec::new(), 0, 0, Some(e)));
            return;
        }
        let Some(shared) = self.reading.get(&session_id) else {
            self.hub.send(empty());
            return;
        };
        // Waits for the first read of the transcript.
        let mut guard = self.read_conversation(&session_id, &shared).await;
        let c = &mut *guard;
        let Some(tail) = c.tail.as_ref() else {
            // A new session has no transcript until its first message; that is an empty conversation, not an error.
            self.hub.send(empty());
            return;
        };
        let m = match tail.page(before.map(|b| b.0), limit.0).await {
            Ok(mut p) => {
                c.meta.cards.attach(&mut p.entries);
                match reply(p.entries, p.start, p.total, None) {
                    DaemonToHub::TranscriptPage {
                        request_id,
                        session_id,
                        entries,
                        start,
                        total,
                        error,
                        ..
                    } if turns => DaemonToHub::TranscriptPage {
                        turns: Some(self.titled(&session_id, tail.turns())),
                        request_id,
                        session_id,
                        entries,
                        start,
                        total,
                        error,
                    },
                    m => m,
                }
            }
            Err(e) => reply(Vec::new(), 0, 0, Some(format!("Error: {e}"))),
        };
        drop(guard);
        self.hub.send(m);
    }

    /// A page of a conversation of Claude Code's, as far as its transcript has been read: as AgySessions::page gives one.
    pub(super) async fn transcript_page(
        &self,
        id: &str,
        before: Option<i64>,
        limit: i64,
    ) -> (Vec<TranscriptEntry>, i64, i64, Option<String>) {
        let none = |error| (Vec::new(), 0, 0, error);
        let Some(shared) = self.reading.get(id) else {
            return none(None);
        };
        let c = self.read_conversation(id, &shared).await;
        let Some(tail) = c.tail.as_ref() else {
            return none(None);
        };
        match tail.page(before, limit).await {
            Ok(p) => (p.entries, p.start, p.total, None),
            Err(e) => none(Some(e.to_string())),
        }
    }

    /// The turns with the titles made of them.
    pub(super) fn titled(&self, session_id: &str, turns: &[TranscriptTurn]) -> Vec<TranscriptTurn> {
        let titles = self.reading.turn_titles.of(session_id);
        turns
            .iter()
            .map(|t| TranscriptTurn {
                title: titles.get(&t.uuid).cloned(),
                ..t.clone()
            })
            .collect()
    }

    /// Tells of a turn (transcript.turn) that was titled, or that began in a session of Codex or Antigravity, with its
    /// title if it has one (a conversation read again begins its turns again). One at a time, from reading the title:
    /// of a turn told twice at once, the last one told has the title kept last.
    pub(super) fn tell_turn(&self, session_id: String, turn: TranscriptTurn) {
        let _one = self.reading.telling.lock().unwrap();
        for turn in self.titled(&session_id, std::slice::from_ref(&turn)) {
            self.hub.send_gained(DaemonToHub::TranscriptTurn {
                session_id: session_id.clone(),
                turn,
            });
        }
    }

    /// A turn of a session started from Gasho ended (its Stop hook, with Claude's reply): its title is made, kept and
    /// told (session-paging).
    pub(super) fn title_turn(self: &Arc<Self>, session_id: &str, payload: &Value) {
        if !self.managed().has(session_id) {
            return;
        }
        let reply = payload
            .get("last_assistant_message")
            .and_then(Value::as_str)
            .map(crate::js::trim)
            .unwrap_or("");
        if reply.is_empty() {
            return;
        }
        let (id, reply) = (session_id.to_string(), reply.to_string());
        super::spawn(self, move |d| async move {
            // The turn's instruction was read before; it is its last one unless the transcript was not read since.
            d.poll_tails_of(Some(&HashSet::from([id.clone()]))).await;
            let Some(turn) = d.turns_now(&id).await.and_then(|t| t.last().cloned()) else {
                return;
            };
            // With the session's account while sessions pick theirs, else the default's.
            let env = match d.claude_account_of(&id) {
                Some(account) => d.accounts.prepare(crate::accounts::Agent::Claude, &account),
                None => d.accounts.default_env(crate::accounts::Agent::Claude),
            };
            d.make_title(&id, turn, &reply, &env).await;
        });
    }

    /// A turn of a session of Codex or Antigravity ended as completed, with the agent's last message: its title is made
    /// as a turn of Claude Code's is (from its mark, else by Claude Code's Haiku with Claude Code's default account),
    /// kept and told. Without Claude Code, only a reply with a mark is titled.
    pub(super) fn title_agent_turn(self: &Arc<Self>, session_id: &str, reply: String) {
        let reply = crate::js::trim(&reply).to_string();
        if reply.is_empty() {
            return;
        }
        let claude = self.state.lock().unwrap().claude.as_ref().map(|c| c.status) == Some(AgentStatus::Available);
        if !claude && crate::turn_titles::by_mark(&reply).is_none() {
            return;
        }
        let id = session_id.to_string();
        super::spawn(self, move |d| async move {
            // The conversation is read first if no page of it was asked for: the turn is known by its instruction.
            let Some(turn) = d.turns_now(&id).await.and_then(|t| t.last().cloned()) else {
                return;
            };
            let env = d.accounts.default_env(crate::accounts::Agent::Claude);
            d.make_title(&id, turn, &reply, &env).await;
        });
    }

    /// The turns of a session's conversation as they are now: Claude Code's as its transcript was last read, Codex's
    /// and Antigravity's as gasho-daemon holds them (Codex's read first when they have not been).
    async fn turns_now(&self, id: &str) -> Option<Vec<TranscriptTurn>> {
        if self.codex.has(id) {
            return self.codex.turns(id).await;
        }
        if let Some(acp) = self.acp_of(id) {
            return acp.turns(id);
        }
        let shared = self.reading.get(id)?;
        let c = self.read_conversation(id, &shared).await;
        Some(c.tail.as_ref()?.turns().to_vec())
    }

    /// Makes the title of a turn that ended with `reply` (with Claude Code's environment `env`), keeps it and tells it.
    async fn make_title(&self, id: &str, turn: TranscriptTurn, reply: &str, env: &[(String, String)]) {
        let titles = &self.reading.turn_titles;
        if titles.make(id, &turn.uuid, &turn.prompt, reply, env).await.is_none() {
            return;
        }
        // As it is now: more of it may have been read meanwhile, and a later reply may have titled it.
        let now = self
            .turns_now(id)
            .await
            .and_then(|turns| turns.into_iter().find(|t| t.uuid == turn.uuid));
        self.tell_turn(id.into(), now.unwrap_or(turn));
    }

    /// What a session's conversation says that hibernating it needs (see asleep.rs), once it is followed.
    pub(crate) async fn conversation_state(&self, id: &str) -> Option<ConversationState> {
        let shared = self.reading.get(id)?;
        let c = self.read_conversation(id, &shared).await;
        Some(ConversationState {
            has_transcript: c.transcript.is_some(),
            transcript: c.transcript.clone(),
            claude_status: c.claude.status.clone(),
            claude_at: c.claude.at,
            question: c.meta.question.is_some(),
            scheduled_at: c.meta.scheduled_at,
            named_model: c.meta.named_model.clone(),
            banner_model: c.banner_model.clone(),
        })
    }

    /// A fork's copy seen by a refresh before its transcript was written would be streamed from its start: every copied
    /// message would reach browsers as a new one. It is read as a whole instead; nobody has typed into it yet.
    pub(crate) async fn read_whole_when_written(&self, id: &str) {
        if let Some(shared) = self.reading.get(id) {
            let mut c = shared.lock().await;
            if c.transcript.is_none() {
                c.saw_without_transcript = false;
            }
        }
    }

    /// Reads a transcript that no session follows (one left behind under an earlier id) for what it says.
    pub(crate) async fn meta_of(&self, file: PathBuf) -> TranscriptMeta {
        follow_transcript(file).await.1
    }

    /// Saves the tokens per day now (after a fork is remembered).
    pub(crate) fn save_token_days(&self) {
        self.reading.token_days.lock().unwrap().save_now();
    }

    /// The sessions whose tokens are counted: those started from Gasho, and when each was forked, if it is a fork.
    pub(crate) fn counted_sessions(&self) -> Vec<(String, Option<i64>)> {
        let managed = self.launched.managed.lock().unwrap();
        managed.all().map(|m| (m.session_id.clone(), m.forked_at())).collect()
    }

    /// How often the session's transcript was opened to read what was appended, for the tests of other modules.
    #[cfg(all(test, unix))]
    pub(crate) async fn transcript_opened_for_tests(&self, id: &str) -> usize {
        match self.reading.get(id) {
            Some(c) => c.lock().await.tail.as_ref().map_or(0, |t| t.opened),
            None => 0,
        }
    }

    /// The tokens per day and the forks it keeps, for the tests of other modules.
    #[cfg(all(test, unix))]
    pub(crate) fn token_days_for_tests(&self) -> std::sync::MutexGuard<'_, TokenDays> {
        self.reading.token_days.lock().unwrap()
    }

    /// The session is a fork made at `at` (TokenDays::remember_fork): what its transcript has from before then is not
    /// its own.
    pub(crate) fn remember_fork(&self, session_id: &str, at: i64) {
        self.reading.token_days.lock().unwrap().remember_fork(session_id, at);
    }

    /// What a session of Codex has used per day (codex_tokens.rs): kept and told as Claude Code's sessions' days are.
    pub(crate) fn record_token_days(&self, session_id: &str, days: &IndexMap<String, i64>) {
        self.reading
            .token_days
            .lock()
            .unwrap()
            .record(session_id, days, now_ms());
    }

    /// What the screen of a session started from Gasho shows (readManagedScreens): the effort level and ultracode on the
    /// line above the prompt box, ultracode in the rule above it, the `↯` of fast mode by the prompt box (`fast`: only
    /// that it is on; the screen is not trusted to tell it is off), and the model in the welcome banner, which counts
    /// only until the transcript records one. Returns whether the session changed.
    pub(crate) async fn screen_shows(
        &self,
        session_id: &str,
        status: Option<(EffortLevel, bool)>,
        ultracode: Option<bool>,
        fast: bool,
        banner: Option<String>,
    ) -> bool {
        let shared = self.conversation(session_id);
        let mut c = self.read_conversation(session_id, &shared).await;
        let mut s = self.state.lock().unwrap();
        let Some(info) = s.tracked.get_mut(session_id) else {
            return false;
        };
        let before = (info.effort, info.ultracode, info.fast, info.model.clone());
        if let Some((effort, on)) = status {
            info.effort = Some(effort);
            c.shown_effort = Some(effort);
            c.shown_ultracode = Some(on);
            info.ultracode = Some(on);
        }
        if ultracode.is_some() {
            c.shown_ultracode = ultracode;
            info.ultracode = ultracode;
        }
        if fast {
            info.fast = Some(true);
        }
        if c.meta.model.is_none()
            && let Some(b) = banner
        {
            c.banner_model = Some(b.clone());
            info.model = Some(b);
        }
        before != (info.effort, info.ultracode, info.fast, info.model.clone())
    }

    /// A session of Claude Code was started (or brought back) from Gasho with `--effort <effort>` (None: without it):
    /// that is its effort level until its transcript or its screen says one. Returns whether the session changed.
    pub(crate) async fn started_with_effort(&self, session_id: &str, effort: Option<EffortLevel>) -> bool {
        let shared = self.conversation(session_id);
        let mut c = self.read_conversation(session_id, &shared).await;
        c.launch_effort = effort;
        let mut s = self.state.lock().unwrap();
        let Some(info) = s.tracked.get_mut(session_id) else {
            return false;
        };
        let before = info.effort;
        info.effort = c.meta.effort.or(c.shown_effort).or(c.launch_effort);
        before != info.effort
    }

    /// A session started from Gasho was removed: what it wrote since it was last counted is counted, and the days saved.
    pub(crate) async fn count_removed(&self, session_id: &str) {
        if let Some(shared) = self.reading.get(session_id) {
            let mut c = shared.lock().await;
            if let Some(tokens) = c.tokens.as_mut() {
                self.count_last_tokens(session_id, tokens).await;
            }
        }
        self.reading.token_days.lock().unwrap().save_now();
    }

    /// Whether a counted session has stopped working since its tokens were last looked at.
    fn note_stops(&self, c: &mut Conversation, status: SessionStatus) {
        if c.status == Some(SessionStatus::Busy) && status != SessionStatus::Busy {
            c.tokens_due = true;
        }
        c.status = Some(status);
    }

    /// Sessions started from Gasho: the tokens they have used, read from their transcripts and their subagents'.
    /// `only`: these sessions only, else all of them. A hibernated one's are counted to the end once its Claude Code has
    /// ended, and not read again until it comes back: its hours are only made again from what was counted.
    pub(super) async fn count_tokens(self: &Arc<Self>, only: Option<&HashSet<String>>) {
        let now = now_ms();
        let sleeping = self.sleeping();
        for (id, forked_at) in self.counted_sessions() {
            // One read for the first time is counted the next time, once it is read.
            if !super::reads(only, &id) || self.reading.first_reading(&id) {
                continue;
            }
            let Some(shared) = self.reading.get(&id) else { continue };
            let mut c = shared.lock().await;
            let Some(transcript) = c.transcript.clone() else {
                continue;
            };
            let Some(status) = self.state.lock().unwrap().tracked.get(&id).map(|i| i.status) else {
                continue;
            };
            self.note_stops(&mut c, status);
            // A fork's transcript starts with a copy of the conversation it was forked from: not this session's
            // tokens. A fork opened again from the history is known as one only by what was remembered when it was
            // made.
            if c.tokens.is_none() {
                let since = self.reading.token_days.lock().unwrap().forked_at(&id).or(forked_at);
                c.tokens = Some(TokenCounter::new(transcript, since));
            }
            if status != SessionStatus::Busy && !c.tokens_due && c.tokens_at.is_some_and(|at| now - at < TOKENS_IDLE_MS)
            {
                continue;
            }
            c.tokens_at = Some(now);
            c.tokens_due = false;
            let asleep = sleeping.contains(&id);
            let counted = asleep && c.counted_asleep;
            let Some(tokens) = c.tokens.as_mut() else { continue };
            if !counted {
                tokens.update().await;
            }
            let (totals, hours, complete) = (tokens.totals(), tokens.hours(now), tokens.complete());
            if complete && !counted {
                self.reading.token_days.lock().unwrap().record(&id, &tokens.days(), now);
            }
            c.counted_asleep = asleep && complete;
            if let Some(info) = self.state.lock().unwrap().tracked.get_mut(&id) {
                info.tokens = Some(totals.wire());
                info.token_hours = Some(hours.into_iter().map(|(h, u)| (Int(h), u.wire())).collect());
            }
        }
        self.emit_token_days(now);
    }

    /// What a session that has ended wrote since it was last counted: its days stay after it is gone.
    async fn count_last_tokens(&self, session_id: &str, tokens: &mut TokenCounter) {
        loop {
            tokens.update().await;
            if tokens.complete() {
                break;
            }
        }
        self.reading
            .token_days
            .lock()
            .unwrap()
            .record(session_id, &tokens.days(), now_ms());
    }

    /// The days whose totals changed, at most once a minute; they are saved at the same pace.
    fn emit_token_days(&self, now: i64) {
        {
            let mut at = self.reading.token_days_at.lock().unwrap();
            if now - *at < TOKEN_DAYS_EVERY_MS {
                return;
            }
            *at = now;
        }
        let mut days = self.reading.token_days.lock().unwrap();
        days.save(now);
        if !self.hub.connected() {
            return;
        }
        let changed = days.take_changed();
        drop(days);
        if !changed.is_empty() {
            self.hub.send(DaemonToHub::TokenDays { days: changed });
        }
    }

    /// The whole year, once connected: also what changed while the Gasho server could not be told.
    pub(super) fn emit_all_token_days(&self) {
        let now = now_ms();
        *self.reading.token_days_at.lock().unwrap() = now;
        let days = self.reading.token_days.lock().unwrap().all(now);
        self.hub.send(DaemonToHub::TokenDays { days });
    }

    /// The files Claude sent in a session's conversation that the screen may read (media.get), or None for a session
    /// this daemon does not follow, or not yet: the caller waits for the first refresh.
    pub(super) async fn sent_file(&self, session_id: &str, path: &str) -> Option<bool> {
        if !self.state.lock().unwrap().tracked.contains_key(session_id) {
            return None;
        }
        let Some(shared) = self.reading.get(session_id) else {
            return Some(false);
        };
        let c = self.read_conversation(session_id, &shared).await;
        Some(c.meta.sent_files.as_ref().is_some_and(|f| f.contains(path)))
    }
}

#[cfg(all(test, unix))]
mod tests;
