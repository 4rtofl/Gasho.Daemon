// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The parts of daemon.ts that 4rtofl/Gasho.Daemon#5 moves: sessions started from Gasho that nobody uses are
// hibernated (their Claude Code and terminal end, and the session stays in Gasho) and brought back with
// `claude --resume` when they are used (hibernate.rs decides); sessions are forked; the conversations of a folder are
// listed and opened again; and folders and repositories are made and registered from Gasho (folders.rs, repos.rs).
// The model names that the /model picker gives are models.rs's.
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{
    AgentKind, CommandResult, DaemonToHub, EffortLevel, HubToDaemon, Int, SessionInfo, SessionInfoHibernation,
    SessionStatus,
};
use indexmap::IndexMap;
use tokio::time::Instant;

use crate::codex_sessions::NOTHING_SAID;
use crate::daemon::Daemon;
use crate::daemon::busy::SwitchError;
use crate::daemon::conversation::ConversationState;
use crate::dialogs::title_name;
use crate::folders::{CLONE_TIMEOUT, CLONEABLE_TIMEOUT, clone_repo, cloneable_repos, create_folder};
use crate::hibernate::{HibernateFacts, ResumeState, may_hibernate, resume_args, resume_model};
use crate::history::{HISTORY_LIMIT, NO_RECORD, conversation_facts, merged, past_conversations};
use crate::launch::{ClaudeStart, InputOutcome, MCP_DECLINED, NO_TERMINAL, Trust, TypeResult, error, result};
use crate::log;
use crate::managed::{
    Hibernated, ManagedSession, QueuedInput, fork_name, is_alive, rename_command, session_name, terminal_name,
};
use crate::screen::{PLAN, permission_mode_shown, resume_question_shown, typed_in_box};
use crate::sessions::AgentRow;
use crate::terminal::HostHello;
use crate::transcript::{ClaudeState, find_transcript};
use crate::util::{aside, by_name, named, now_ms, resolve, terminal_label};

/// How often the sessions are looked at for one to hibernate (see hibernate_idle).
pub const HIBERNATE_CHECK: Duration = Duration::from_secs(60);
/// A fork: how long Claude Code may take to show its prompt box once it runs, and then to write the copy's transcript.
/// A hibernated session whose account was logged out (with force) meanwhile.
const ACCOUNT_GONE: &str = "このセッションのアカウントは、ログアウトされて、もう保存されていません。アカウントを選んで再開するか、フォークしてください。";
const FORK_READY: Duration = Duration::from_secs(15);
const FORK_TRANSCRIPT: Duration = Duration::from_secs(5);
/// Why a hibernated session is not brought back while its conversation is open elsewhere (see hibernated_row).
pub const OPEN_OUTSIDE: &str =
    "この会話は Gasho の外の Claude Code で開かれています。そちらを終了してから、もう一度再開してください。";
const RESUME_ASKED: &str = "前の発言から時間がたっていて会話も長いため、Claude Code が再開のしかたを尋ねました。会話はそのまま引き継いでいます。次の返答では、会話をすべて読み直します（時間とトークンが多くかかります）。";
const FORK_RESUME_ASKED: &str = "前の発言から時間がたっていて会話も長いため、Claude Code が再開のしかたを尋ねました。フォークなので、会話はそのまま引き継いでいます。次の返答では、会話をすべて読み直します（時間とトークンが多くかかります）。";

/// What facts_base reads of a running session started from Gasho.
struct FactsBase {
    info: SessionInfo,
    c: ConversationState,
    zellij: bool,
    terminal: String,
    pid: i64,
    cwd: String,
    launched_at: i64,
    scheduled_at: i64,
    can_launch: bool,
}

type Waking = Shared<BoxFuture<'static, CommandResult>>;
type Ending = Shared<BoxFuture<'static, ()>>;

/// What the daemon keeps for the sessions that sleep and come back, and for reading the model names (the fields of
/// daemon.ts's Daemon for them).
#[derive(Default)]
pub struct Asleep {
    /// The hibernated sessions being brought back, and how that ends (see wake).
    waking: Mutex<HashMap<String, Waking>>,
    /// The sessions whose Claude Code is being ended to hibernate them (it may still be listed), and when that is done.
    hibernating: Mutex<HashMap<String, Ending>>,
    /// Terminals found still bringing a session back after a restart of gasho-daemon, to be taken over (see
    /// settle_hibernated): the terminal and its Claude Code's PID.
    interrupted: Mutex<HashMap<String, (String, i64)>>,
    /// The sessions being given the orchestration tools (orchestrate.rs): what is typed once they are back is typed by
    /// the look at their inputs that gives them.
    pub(crate) reopening: Mutex<HashSet<String>>,
    sweeping_idle: AtomicBool,
    /// The rows of Claude Code's accounts that are one account are being made one (merge.rs), and may be.
    merging: AtomicBool,
    merge_ready: AtomicBool,
    /// The sessions that did not come back with the account kept of two that are one: they stay with theirs.
    stays: Mutex<HashSet<String>>,
    /// No look at the /model picker just for the model names before this time (ms; models.rs).
    pub(crate) next_models_probe: Mutex<i64>,
    /// Sessions where a /model picker may still open from a look at the model names, and until when (ms) to watch them.
    pub(crate) late_picker: Mutex<HashMap<String, i64>>,
    /// For the tests: told when a restart starts giving a Claude Code that was being ended the time an end takes
    /// (ends_in_time), so that it can be ended just then.
    #[cfg(test)]
    ending_waited: tokio::sync::Notify,
}

fn asleep_result(session_id: &str) -> CommandResult {
    CommandResult {
        session_id: Some(session_id.into()),
        ..result(true)
    }
}

fn with_warnings(r: CommandResult, warnings: &[String]) -> CommandResult {
    CommandResult {
        warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        ..r
    }
}

/// The word a protocol enum is written as ("high").
fn word<T: serde::Serialize>(v: &T) -> Option<String> {
    serde_json::to_value(v).ok()?.as_str().map(String::from)
}

fn effort_of(word: &str) -> Option<EffortLevel> {
    serde_json::from_value::<EffortLevel>(serde_json::Value::String(word.into()))
        .ok()
        .filter(|e| *e != EffortLevel::Unrecognized)
}

async fn sleep(d: Duration) {
    tokio::time::sleep(d).await;
}

impl Daemon {
    fn asleep(&self) -> &Asleep {
        &self.launched.asleep
    }

    /// The hibernated sessions whose Claude Code has ended (none writes their transcripts any more): not those whose
    /// end has not finished, nor those opened outside Gasho and kept for the inputs waiting for them (that Claude Code
    /// writes theirs).
    pub(crate) fn sleeping(&self) -> HashSet<String> {
        let hibernating: HashSet<String> = self.asleep().hibernating.lock().unwrap().keys().cloned().collect();
        let asleep: Vec<String> = {
            self.managed()
                .all()
                .filter(|m| {
                    m.hibernated
                        .as_ref()
                        .is_some_and(|h| h.resume_error.as_deref() != Some(OPEN_OUTSIDE))
                        && !hibernating.contains(&m.session_id)
                })
                .map(|m| m.session_id.clone())
                .collect()
        };
        let s = self.state.lock().unwrap();
        asleep
            .into_iter()
            .filter(|id| s.tracked.get(id).is_none_or(|i| i.pid.is_none()))
            .collect()
    }

    pub(crate) fn is_waking(&self, id: &str) -> bool {
        self.asleep().waking.lock().unwrap().contains_key(id)
    }

    fn is_own(&self, pid: i64) -> bool {
        self.launched.own_pids.lock().unwrap().contains(&pid)
    }

    /// The messages of the Gasho server that this part answers; the others are given back.
    pub fn on_asleep_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let d = self.clone();
        let (request_id, work): (String, BoxFuture<'static, CommandResult>) = match m {
            H::SessionFork {
                request_id,
                session_id,
                name,
                account,
            } => (
                request_id,
                Box::pin(async move { d.fork(&session_id, name.as_deref(), None, account.as_deref()).await }),
            ),
            H::SessionHistory {
                request_id,
                cwd,
                subfolders,
            } => (
                request_id,
                Box::pin(async move { d.history(&cwd, subfolders == Some(true)).await }),
            ),
            H::SessionResume {
                request_id,
                session_id,
                account,
            } => (
                request_id,
                Box::pin(async move { d.resume(&session_id, account.as_deref()).await }),
            ),
            H::SessionSwitchAccount {
                request_id,
                session_id,
                account,
            } => (
                request_id,
                Box::pin(async move { d.switch_account(&session_id, &account).await }),
            ),
            H::SessionWake { request_id, session_id } => {
                (request_id, Box::pin(async move { d.wake_asked(&session_id) }))
            }
            H::FolderCreate {
                request_id,
                parent,
                name,
            } => (
                request_id,
                Box::pin(async move {
                    match create_folder(&parent, &name).await {
                        Ok(path) => {
                            log!("made the folder {path}");
                            CommandResult {
                                path: Some(path),
                                ..result(true)
                            }
                        }
                        Err(e) => error(e),
                    }
                }),
            ),
            H::RepoClone {
                request_id,
                parent,
                repo,
                name,
            } => (
                request_id,
                Box::pin(async move {
                    log!("cloning {repo} into {parent}");
                    match clone_repo(&d.cfg.gh_bin, &parent, &repo, name.as_deref(), CLONE_TIMEOUT).await {
                        Ok(path) => {
                            log!("cloned {repo} into {path}");
                            CommandResult {
                                path: Some(path),
                                ..result(true)
                            }
                        }
                        Err(e) => {
                            log!("could not clone {repo}: {e}", e = aside(&e));
                            error(e)
                        }
                    }
                }),
            ),
            H::RepoCloneable { request_id } => (
                request_id,
                Box::pin(async move {
                    match cloneable_repos(&d.cfg.gh_bin, CLONEABLE_TIMEOUT).await {
                        Ok(repos) => CommandResult {
                            cloneable: Some(repos),
                            ..result(true)
                        },
                        Err(e) => {
                            log!("could not list the repositories gh can clone: {e}", e = aside(&e));
                            error(e)
                        }
                    }
                }),
            ),
            H::RepoRegister { request_id, path } => (
                request_id,
                Box::pin(async move {
                    let r = d.registered.lock().await.register(&resolve(Path::new(&path))).await;
                    match r {
                        Ok(path) => {
                            d.refresh_repos().await;
                            CommandResult {
                                path: Some(path),
                                ..result(true)
                            }
                        }
                        Err(e) => error(e),
                    }
                }),
            ),
            H::RepoUnregister { request_id, path } => (
                request_id,
                Box::pin(async move {
                    d.registered.lock().await.unregister(&path).await;
                    d.refresh_repos().await;
                    result(true)
                }),
            ),
            other => return Some(other),
        };
        let d = self.clone();
        tokio::spawn(async move {
            let result = work.await;
            d.hub.send(DaemonToHub::CommandResult { request_id, result });
        });
        None
    }

    // ---- what is kept of the sessions while they run ----

    /// Keeps what a running session goes on with after /clear, which its new transcript does not say: its effort level,
    /// and when Claude last scheduled work in its process (remember in daemon.ts).
    pub(crate) async fn remember(&self, session_id: &str, effort: Option<EffortLevel>, scheduled_at: Option<i64>) {
        if let Some(e) = effort {
            self.remember_effort(session_id, e).await;
        }
        let Some(at) = scheduled_at else { return };
        let changed = {
            let mut mg = self.managed();
            match mg.get_mut(session_id) {
                // From before this Claude Code started, its transcript can still say so: that work ended with the
                // process then.
                Some(m) if m.hibernated.is_none() && at >= m.launched_at.0 && at > m.scheduled_at().unwrap_or(0) => {
                    m.set_scheduled_at(Some(at));
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.save_managed().await;
        }
    }

    /// Keeps a running session's effort level, which it goes on with after /clear without anything saying so.
    pub(crate) async fn remember_effort(&self, session_id: &str, effort: EffortLevel) {
        let Some(e) = word(&effort).filter(|_| effort != EffortLevel::Unrecognized) else {
            return;
        };
        let changed = {
            let mut mg = self.managed();
            match mg.get_mut(session_id) {
                Some(m) if m.hibernated.is_none() && m.effort() != Some(e.as_str()) => {
                    m.set_effort(&e);
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.save_managed().await;
        }
    }

    /// gasho-daemon was not running when a session went on under a new id: what its earlier conversation says is read
    /// now (readLeftBehind).
    pub(crate) async fn read_left_behind(&self, from: &str, name: &str) {
        let Some(found) = find_transcript(&self.cfg.claude_dir, from).await else {
            return;
        };
        if tokio::fs::metadata(&found).await.is_err() {
            log!("{}: cannot read {}", by_name(name, from), found.display());
            return;
        }
        let meta = self.meta_of(found).await;
        self.remember(from, meta.effort, meta.scheduled_at).await;
    }

    // ---- hibernated sessions ----

    /// What a hibernated session shows, over what was last known of it while it ran (hibernatedInfo).
    pub(crate) fn hibernated_info(&self, id: &str, h: &Hibernated, info: &mut SessionInfo) {
        info.status = SessionStatus::Idle;
        info.waiting_for = None;
        info.pid = None;
        info.rc_mode = gasho_protocol::RcMode::None;
        if let Some(m) = &h.model {
            info.model = Some(m.clone());
        }
        if let Some(e) = h.effort.as_deref().and_then(effort_of) {
            info.effort = Some(e);
        }
        if let Some(u) = h.ultracode {
            info.ultracode = Some(u);
        }
        if let Some(f) = h.fast {
            info.fast = Some(f);
        }
        info.plan = (h.permission_mode.as_deref() == Some(PLAN)).then_some(true);
        info.hibernation = Some(if self.is_waking(id) {
            SessionInfoHibernation::Resuming
        } else {
            SessionInfoHibernation::Hibernated
        });
        if let Some(e) = &h.resume_error {
            info.resume_error = Some(e.clone());
        }
    }

    /// A session going to sleep or coming back has done so (remove waits for it, to remove what it turns out to be).
    pub(crate) async fn settled_asleep(&self, session_id: &str) {
        let ending = self.asleep().hibernating.lock().unwrap().get(session_id).cloned();
        if let Some(e) = ending {
            e.await;
        }
        let waking = self.asleep().waking.lock().unwrap().get(session_id).cloned();
        if let Some(w) = waking {
            w.await;
        }
    }

    /// After a restart of gasho-daemon: a session saved as hibernated may still have a Claude Code running, as the
    /// restart can come while it is being ended or brought back. Two must never have the conversation open. A terminal
    /// that was bringing it back is taken over (wake_interrupted). One that was being ended gets the time an end takes:
    /// if it goes on running, it was never stopped, and the session simply is not hibernated. A terminal slow to answer
    /// is missing from `live`, so `claude agents` is asked too.
    pub(crate) async fn settle_hibernated(
        &self,
        id: &str,
        live: &IndexMap<String, HostHello>,
        listed: &mut Option<Option<Vec<AgentRow>>>,
    ) {
        let Some((resuming_in, terminal, pid, name)) = self.managed().get(id).and_then(|m| {
            let h = m.hibernated.as_ref()?;
            Some((h.resuming_in.clone(), m.terminal.clone(), m.pid.0, m.name.clone()))
        }) else {
            return;
        };
        if let Some(r) = resuming_in {
            if let Some(host) = live.get(&r).filter(|h| h.exited.is_none() && is_alive(h.pid)) {
                self.launched.own_pids.lock().unwrap().insert(host.pid);
                self.asleep()
                    .interrupted
                    .lock()
                    .unwrap()
                    .insert(id.into(), (r, host.pid));
                return;
            }
            // Also one that was too slow to answer just now.
            self.launched.terminals.kill(&r).await;
            if let Some(h) = self.managed().get_mut(id).and_then(|m| m.hibernated.as_mut()) {
                h.resuming_in = None;
            }
        }
        let host = live.get(&terminal);
        if host.map(|h| h.pid) != Some(pid) {
            if listed.is_none() {
                *listed = Some(self.list_claude(self.claude_account_of(id).as_deref()).await.ok());
            }
            let rows = listed.as_ref().and_then(|l| l.as_deref()).unwrap_or_default();
            if !still_runs(pid, id, rows) {
                return;
            }
        }
        if self.ends_in_time(pid, host).await {
            self.launched.terminals.kill(&terminal).await;
            return;
        }
        log!(
            "{} still runs in {}; it is not hibernated",
            named(&name, id),
            terminal_label(&terminal)
        );
        self.stay_awake(id);
    }

    /// Gives a Claude Code that was being ended the time an end takes, and tells whether it has ended.
    async fn ends_in_time(&self, pid: i64, host: Option<&HostHello>) -> bool {
        #[cfg(test)]
        self.asleep().ending_waited.notify_one();
        let exited = host.is_some_and(|h| h.exited.is_some());
        let mut waited = Duration::ZERO;
        while waited < self.launched.end_wait && !exited && is_alive(pid) {
            sleep(Duration::from_millis(250)).await;
            waited += Duration::from_millis(250);
        }
        exited || !is_alive(pid)
    }

    /// The session turns out not to be hibernated: its Claude Code runs on, and a new name given meanwhile is sent to it.
    fn stay_awake(&self, id: &str) {
        let mut mg = self.managed();
        let Some(m) = mg.get_mut(id) else { return };
        let h = m.hibernated.take();
        let name = m.name.clone();
        if h.and_then(|h| h.renamed) == Some(true) {
            mg.unshift(
                id,
                QueuedInput {
                    text: rename_command(&name),
                    auto: true,
                    ..QueuedInput::default()
                },
            );
        }
    }

    /// Whether a Claude Code that is not Gasho's has this hibernated session's conversation open.
    async fn open_outside(&self, id: &str, pid: i64) -> Result<bool, String> {
        let rows = self.list_claude(self.claude_account_of(id).as_deref()).await?;
        Ok(rows.iter().any(|r| {
            r.session_id.as_deref() == Some(id)
                && r.pid.is_some_and(|p| p.0 != pid && !self.is_own(p.0) && is_alive(p.0))
        }))
    }

    /// A hibernated session is followed again, from its transcript (after a restart of gasho-daemon, or once it is
    /// hibernated again).
    pub(crate) async fn track_hibernated(self: &Arc<Self>, id: &str) {
        let Some((cwd, name)) = self.managed().get(id).map(|m| (m.cwd.clone(), m.name.clone())) else {
            return;
        };
        let mut info = crate::daemon::new_session(&AgentRow {
            session_id: Some(id.into()),
            cwd: Some(cwd.clone()),
            ..AgentRow::default()
        });
        info.name = Some(name);
        info.status = SessionStatus::Idle;
        self.state.lock().unwrap().tracked.insert(id.into(), info);
        self.follow(id, ClaudeState::default()).await;
        let (github, repos, worktree) = self.folder_details(&cwd).await;
        if let Some(info) = self.state.lock().unwrap().tracked.get_mut(id) {
            info.github = github;
            info.repos = repos;
            info.worktree = worktree;
        }
    }

    /// A line of `claude agents` with the id of a hibernated session. The Claude Code that was ended may still be
    /// listed (the list can take seconds to read), and one coming back is Gasho's own. Any other has the conversation
    /// open outside Gasho: two processes must not write one conversation, so Gasho lets go of the session, which goes on
    /// as one started outside Gasho. While inputs wait for it, it stays, and the screen says why they cannot be sent.
    /// Returns whether the line is to be passed over.
    pub(crate) async fn hibernated_row(&self, row: &AgentRow) -> bool {
        let id = row.session_id.clone().unwrap_or_default();
        let (pid, name, error) = {
            let mg = self.managed();
            let Some(m) = mg.get(&id) else { return false };
            let Some(h) = &m.hibernated else { return false };
            (m.pid.0, m.name.clone(), h.resume_error.clone())
        };
        if self.asleep().hibernating.lock().unwrap().contains_key(&id) || row.pid == Some(Int(pid)) {
            return true;
        }
        if self.is_waking(&id) {
            return false;
        }
        // One that failed to come back, or has ended since the list was read.
        match row.pid {
            Some(p) if !self.is_own(p.0) && is_alive(p.0) => {}
            _ => return true,
        }
        if self.managed().pending_inputs(&id) > 0 {
            if error.as_deref() != Some(OPEN_OUTSIDE) {
                log!(
                    "hibernated session {} was opened outside Gasho; the inputs waiting for it are kept",
                    named(&name, &id)
                );
                if let Some(h) = self.managed().get_mut(&id).and_then(|m| m.hibernated.as_mut()) {
                    h.resume_error = Some(OPEN_OUTSIDE.into());
                }
                self.save_managed().await;
            }
            return true;
        }
        log!(
            "hibernated session {} was opened outside Gasho; it is no longer one of Gasho's sessions",
            named(&name, &id)
        );
        self.managed().remove(&id);
        self.save_managed().await;
        false
    }

    /// What is read once of a running session started from Gasho to decide whether it can be hibernated (see
    /// hibernate_facts); None when it is not running, or is being brought back.
    async fn facts_base(&self, id: &str) -> Option<FactsBase> {
        let info = self.tracked_info(id)?;
        let (zellij, terminal, pid, cwd, launched_at, kept_scheduled) = {
            let mg = self.managed();
            let m = mg.get(id).filter(|m| m.hibernated.is_none())?;
            (
                m.zellij,
                m.terminal.clone(),
                m.pid.0,
                m.cwd.clone(),
                m.launched_at.0,
                m.scheduled_at(),
            )
        };
        if self.is_waking(id) {
            return None;
        }
        let c = self.conversation_state(id).await?;
        let scheduled_at = c.scheduled_at.unwrap_or(0).max(kept_scheduled.unwrap_or(0));
        let can_launch = self.state.lock().unwrap().can_launch;
        Some(FactsBase {
            info,
            c,
            zellij,
            terminal,
            pid,
            cwd,
            launched_at,
            scheduled_at,
            can_launch,
        })
    }

    /// What is known of the session now, with what its terminal shows. Read again after each wait: an input may come in
    /// meanwhile.
    fn hibernate_facts(
        &self,
        id: &str,
        b: &FactsBase,
        typed: Option<String>,
        attached: bool,
        permission_mode: Option<&'static str>,
    ) -> HibernateFacts {
        let info = self.tracked_info(id).unwrap_or_else(|| b.info.clone());
        let status = serde_json::to_value(info.status)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default();
        let now = Instant::now();
        let pending_inputs = self.managed().pending(id);
        let permission_requests = {
            let mut one = [info.clone()];
            self.with_permission_requests(&mut one);
            one[0].permission_requests.as_ref().map_or(0, Vec::len)
        };
        let operating = self.launched.flushing.lock().unwrap().contains(&b.terminal)
            || self
                .launched
                .settle_until
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|u| *u > now)
            || self.asleep().late_picker.lock().unwrap().contains_key(id);
        HibernateFacts {
            zellij: b.zellij,
            resumable: b.can_launch && b.c.has_transcript,
            status,
            claude_status: b.c.claude_status.clone(),
            background: info.background.as_ref().map_or(0, Vec::len),
            pending_inputs,
            permission_requests,
            question: b.c.question,
            // settle_until keeps its time until the next input: only a time still to come means anything.
            operating,
            scheduled: b.scheduled_at > 0 && b.scheduled_at >= info.started_at.map_or(0, |s| s.0),
            typed,
            attached,
            permission_mode,
            activity: vec![
                info.last_activity_at.map(|a| a.0),
                info.started_at.map(|a| a.0),
                Some(b.launched_at),
                b.c.claude_at.map(|a| a as i64),
            ],
        }
    }

    /// Whether a session started from Gasho has been left alone long enough, and can be stopped without losing
    /// anything: the permission mode to bring it back in if so, and None if not.
    async fn ready_to_hibernate(&self, id: &str, after_ms: i64) -> Option<&'static str> {
        let b = self.facts_base(id).await?;
        let now = now_ms();
        // The terminal is asked only about a session that all the rest allows.
        if !may_hibernate(
            &self.hibernate_facts(id, &b, Some(String::new()), false, Some("auto")),
            now,
            after_ms,
        ) {
            return None;
        }
        if !tokio::fs::metadata(&b.cwd).await.is_ok_and(|m| m.is_dir()) {
            return None;
        }
        if self.current_status(b.pid).await != Some(SessionStatus::Idle) {
            return None;
        }
        let screen = self.launched.terminals.screen(&b.terminal).await.ok()?;
        let hello = self.launched.terminals.hello(&b.terminal).await?;
        let mode = permission_mode_shown(&screen.plain);
        let attached = hello.viewers.unwrap_or(0) > 0;
        may_hibernate(
            &self.hibernate_facts(id, &b, typed_in_box(&screen), attached, mode),
            now,
            after_ms,
        )
        .then_some(mode)?
    }

    /// Hibernates the sessions that nobody uses, one at a time, Codex's too.
    pub async fn hibernate_idle(self: &Arc<Self>) {
        let Some(after_ms) = self.cfg.hibernate_after_ms else {
            return;
        };
        if self.asleep().sweeping_idle.swap(true, Ordering::SeqCst) {
            return;
        }
        let ids: Vec<String> = self.managed().all().map(|m| m.session_id.clone()).collect();
        for id in ids {
            if let Some(mode) = self.ready_to_hibernate(&id, after_ms).await {
                self.hibernate(&id, mode).await;
            }
        }
        self.codex.hibernate_idle(after_ms).await;
        self.antigravity.hibernate_idle(after_ms).await;
        self.qwen.hibernate_idle(after_ms).await;
        self.codex_acp.hibernate_idle(after_ms).await;
        self.asleep().sweeping_idle.store(false, Ordering::SeqCst);
    }

    /// Ends a session's Claude Code and terminal as a removal does, and keeps the session: what it goes on with is
    /// saved first. Its temporary folder and attachments stay, for when it comes back. If that cannot be saved, it is
    /// not hibernated: nothing would remember what it needs to come back, and its Claude Code has not been touched yet.
    pub(crate) async fn hibernate(self: &Arc<Self>, id: &str, permission_mode: &str) {
        self.hibernate_with(id, permission_mode, |_| ()).await;
    }

    /// `given`: what else it comes back with, set as it is hibernated: an input can wake it from then on, while its
    /// Claude Code still ends.
    pub(crate) async fn hibernate_with(
        self: &Arc<Self>,
        id: &str,
        permission_mode: &str,
        given: impl FnOnce(&mut ManagedSession) + Send,
    ) {
        let Some(info) = self.tracked_info(id) else { return };
        let c = self.conversation_state(id).await;
        let named = c.as_ref().and_then(|c| c.named_model.clone());
        let banner = c.as_ref().and_then(|c| c.banner_model.clone());
        // From here on inputs wait for it to come back, and nothing is typed into it.
        let model = resume_model(info.model.as_deref(), &[named.as_deref(), banner.as_deref()]);
        let hibernated = {
            let mut mg = self.managed();
            let Some(m) = mg.get_mut(id) else { return };
            let effort = info
                .effort
                .filter(|e| *e != EffortLevel::Unrecognized)
                .and_then(|e| word(&e))
                .or_else(|| m.effort().map(String::from));
            m.hibernated = Some(Hibernated {
                at: Int(now_ms()),
                model,
                effort,
                ultracode: (info.ultracode == Some(true)).then_some(true),
                fast: (info.fast == Some(true)).then_some(true),
                permission_mode: Some(permission_mode.into()),
                ..Hibernated::default()
            });
            given(m);
            m.hibernated.clone()
        };
        let Some(h) = hibernated else { return };
        let d = self.clone();
        let id_owned = id.to_string();
        let ended: BoxFuture<'static, ()> = Box::pin(async move {
            let id = id_owned.as_str();
            d.end_to_hibernate(id, &h).await;
            d.asleep().hibernating.lock().unwrap().remove(id);
            d.emit_sessions();
            // Inputs that came in meanwhile, if it went on running after all.
            let asleep = d.managed().get(id).is_some_and(|m| m.hibernated.is_some());
            if !asleep {
                d.flush_waiting_inputs();
            }
        });
        let ended = ended.shared();
        self.asleep()
            .hibernating
            .lock()
            .unwrap()
            .insert(id.into(), ended.clone());
        ended.await;
    }

    async fn end_to_hibernate(self: &Arc<Self>, id: &str, h: &Hibernated) {
        let Some(m) = self.managed().get(id).cloned() else {
            return;
        };
        if let Err(e) = self.try_save_managed().await {
            log!(
                "could not save that {} is hibernated; it goes on running {e}",
                named(&m.name, id)
            );
            // Only this hibernation is called off: what it saved meanwhile is the session's.
            if self.managed().get(id).and_then(|m| m.hibernated.as_ref()) == Some(h) {
                self.stay_awake(id);
            }
            return;
        }
        self.emit_sessions();
        self.end_claude(&m, id).await;
        self.launched.settle_until.lock().unwrap().remove(id);
        self.forget_late_picker(id);
        if let Some(info) = self.state.lock().unwrap().tracked.get_mut(id) {
            info.pid = None;
        }
        log!("hibernated {}", named(&m.name, id));
    }

    /// `session.wake`: brings a hibernated session back; the screen follows how that goes with the session's state.
    pub(crate) fn wake_asked(self: &Arc<Self>, session_id: &str) -> CommandResult {
        // Also by an id it had before /clear.
        let Some((id, asleep)) = self
            .managed()
            .find(session_id)
            .map(|m| (m.session_id.clone(), m.hibernated.is_some()))
        else {
            return error("このセッションは見つかりません。");
        };
        if asleep {
            drop(self.wake(&id));
        }
        asleep_result(&id)
    }

    /// Brings a hibernated session back, once however often it is asked for. It goes on whether or not what is
    /// returned is awaited.
    pub(crate) fn wake(self: &Arc<Self>, session_id: &str) -> Waking {
        let mut waking = self.asleep().waking.lock().unwrap();
        if let Some(w) = waking.get(session_id) {
            return w.clone();
        }
        let d = self.clone();
        let id = session_id.to_string();
        let work: BoxFuture<'static, CommandResult> = Box::pin(async move {
            let r = d.start_hibernated(&id).await;
            d.asleep().waking.lock().unwrap().remove(&id);
            d.emit_sessions();
            r
        });
        let w = work.shared();
        waking.insert(session_id.into(), w.clone());
        drop(waking);
        self.emit_sessions();
        tokio::spawn(w.clone());
        w
    }

    /// The session stays hibernated and keeps the inputs sent to it; the screen says why, and can try again. The
    /// terminal tried in is closed, so that the next try is the only Claude Code on the conversation.
    async fn wake_failed(&self, session_id: &str, why: &str) -> CommandResult {
        let resuming_in = {
            let mut mg = self.managed();
            match mg.get_mut(session_id).and_then(|m| m.hibernated.as_mut()) {
                Some(h) => {
                    h.resume_error = Some(why.into());
                    Some(h.resuming_in.take())
                }
                None => None,
            }
        };
        if let Some(r) = resuming_in {
            if let Some(t) = r {
                self.launched.terminals.kill(&t).await;
            }
            if let Err(e) = self.try_save_managed().await {
                log!("could not save why {session_id} did not come back {e}");
            }
        }
        log!("could not bring {session_id} back: {why}");
        error(why)
    }

    /// `claude --remote-control=<name> --resume <id>` with the model and effort level the session had, in a new
    /// terminal. Once its prompt box is shown, ultracode is turned on again and the session is Gasho's to type into: the
    /// inputs sent meanwhile follow. A terminal that a restart of gasho-daemon left bringing it back is gone on with
    /// instead.
    async fn start_hibernated(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let Some(m) = self.managed().get(session_id).cloned() else {
            return asleep_result(session_id);
        };
        if m.hibernated.is_none() {
            return asleep_result(session_id);
        }
        // Also from when it is no longer shown as coming back until it is listed.
        let _starting = self.launched.starting.begin(&m.cwd);
        if let Some(h) = self.managed().get_mut(session_id).and_then(|m| m.hibernated.as_mut()) {
            h.resume_error = None;
        }
        // An input can come in while its Claude Code is still ending: two must never have the conversation open.
        let ending = self.asleep().hibernating.lock().unwrap().get(session_id).cloned();
        if let Some(e) = ending {
            e.await;
        }
        // Its hibernation was called off meanwhile (see hibernate): the Claude Code it has still runs.
        let Some((h, account)) = self
            .managed()
            .get(session_id)
            .and_then(|m| Some((m.hibernated.clone()?, m.account.clone())))
        else {
            return asleep_result(session_id);
        };
        // The account it was started with, or the one that is now.
        if account.as_ref().is_some_and(|a| {
            !self
                .accounts
                .has(crate::accounts::Agent::Claude, &self.accounts.kept(a))
        }) {
            return self.wake_failed(session_id, ACCOUNT_GONE).await;
        }
        let id = session_id.to_string();
        let start = |claude_args: Vec<String>, account: Option<String>, trust: bool| ClaudeStart {
            claude_args,
            resuming: true,
            trust: if trust { Trust::Unseen } else { Trust::No },
            chrome: m.chrome,
            chat: m.is_chat(),
            options: m.start_options(),
            account,
            accept: Some({
                let id = id.clone();
                Arc::new(move |s: &str| s == id)
            }),
        };
        let running = self.asleep().interrupted.lock().unwrap().remove(session_id);
        let started = if let Some((terminal, pid)) = running {
            log!(
                "going on with bringing {} back in {}",
                named(&m.name, session_id),
                terminal_label(&terminal)
            );
            self.claude_listed(
                &terminal,
                pid,
                &m.cwd,
                &m.name,
                &start(Vec::new(), account.clone(), m.trusted),
            )
            .await
        } else {
            let rows = match self.list_claude(self.claude_account_of(session_id).as_deref()).await {
                Ok(r) => r,
                Err(e) => {
                    log!("could not bring {session_id} back {e}");
                    return self
                        .wake_failed(session_id, "Claude Code を再開できませんでした。")
                        .await;
                }
            };
            // A restart cut its end short, and it was not listed then: it goes on, and takes what waits for it.
            if still_runs(m.pid.0, session_id, &rows) && !self.ends_in_time(m.pid.0, None).await {
                log!(
                    "{} still runs in {}; it is not hibernated",
                    named(&m.name, session_id),
                    terminal_label(&m.terminal)
                );
                self.stay_awake(session_id);
                self.save_managed().await;
                self.refresh_wait().await;
                self.flush_waiting_inputs();
                return asleep_result(session_id);
            }
            if !self.state.lock().unwrap().can_launch {
                return self.wake_failed(session_id, NO_TERMINAL).await;
            }
            if !tokio::fs::metadata(&m.cwd).await.is_ok_and(|s| s.is_dir()) {
                return self
                    .wake_failed(session_id, &format!("会話のフォルダーがありません：{}", m.cwd))
                    .await;
            }
            match self.open_outside(session_id, m.pid.0).await {
                Ok(true) => return self.wake_failed(session_id, OPEN_OUTSIDE).await,
                Ok(false) => {}
                Err(e) => {
                    log!("could not bring {session_id} back {e}");
                    return self
                        .wake_failed(session_id, "Claude Code を再開できませんでした。")
                        .await;
                }
            }
            // From here it is started anew: with the one kept, where its account is one of two that are one (merge.rs).
            let account = account.map(|a| self.account_to_wake(session_id, &a));
            self.give_account(session_id, account.clone());
            let trust = self.managed().get(session_id).is_some_and(|m| m.trusted);
            let resuming_in = terminal_name(&m.name, None);
            if let Some(h) = self.managed().get_mut(session_id).and_then(|m| m.hibernated.as_mut()) {
                h.resuming_in = Some(resuming_in.clone());
            }
            self.save_managed().await;
            let state = ResumeState {
                model: h.model.clone(),
                effort: h.effort.clone(),
                permission_mode: h.permission_mode.clone(),
            };
            let mut args = resume_args(session_id, &state);
            if h.unused == Some(true) {
                args[0] = "--session-id".into();
            }
            self.start_claude(&m.cwd, &m.name, start(args, account, trust), Some(resuming_in))
                .await
        };
        let started = match started {
            Ok(s) => s,
            Err(f) => {
                let why = if f.needs_trust.is_some() && !f.fork {
                    "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度再開してください。".to_string()
                } else {
                    f.error
                };
                return self.wake_failed(session_id, &why).await;
            }
        };
        let (terminal, pid) = (started.terminal.clone(), started.pid);
        if !self.prompt_shown(&terminal).await {
            return self
                .wake_failed(
                    session_id,
                    "Claude Code を再開できませんでした（入力欄が時間内に出ませんでした）。",
                )
                .await;
        }
        if h.ultracode == Some(true) {
            let mut out = InputOutcome::default();
            if let Err(e) = self.set_ultracode(&terminal, true, &mut out).await {
                let why = match e {
                    SwitchError::EnterNotTaken(c) => format!("Claude Code did not take the Enter of {c} yet"),
                    SwitchError::Failed(e) => aside(e),
                };
                log!(
                    "{}: could not turn ultracode on again {why}",
                    by_name(&m.name, session_id)
                );
            }
            for w in out.warnings {
                log!("{}: {w}", by_name(&m.name, session_id), w = aside(&w));
            }
        }
        // Gasho's sessions start with fast mode off (fastModePerSessionOptIn): one that slept with it on gets it back.
        // Started in auto mode, it leaves auto mode then, as it had while it was on before it slept.
        if h.fast == Some(true) {
            let mut out = InputOutcome::default();
            if let Err(e) = self.set_fast(&terminal, session_id, true, None, &mut out).await {
                let why = match e {
                    SwitchError::EnterNotTaken(c) => format!("Claude Code did not take the Enter of {c} yet"),
                    SwitchError::Failed(e) => aside(e),
                };
                log!(
                    "{}: could not turn fast mode on again {why}",
                    by_name(&m.name, session_id)
                );
            }
            // The input that woke it has had its answer already: what came of this is only logged.
            for w in out.warnings {
                log!("{}: {w}", by_name(&m.name, session_id), w = aside(&w));
            }
        }
        {
            let mut mg = self.managed();
            let kept = mg.keep_waiting(session_id);
            if let Some(s) = mg.get_mut(session_id) {
                s.terminal = terminal;
                s.pid = Int(pid);
                s.launched_at = Int(now_ms());
                s.reads_attachments = started.reads_attachments;
                s.prompt_hook = true;
                // What was scheduled ended with the Claude Code before this one.
                s.set_scheduled_at(None);
                s.hibernated = None;
                s.trusted = false;
                if kept {
                    s.woken_from = Some(Hibernated {
                        resuming_in: None,
                        resume_error: None,
                        ..h.clone()
                    });
                }
            }
            if h.renamed == Some(true) {
                mg.unshift(
                    session_id,
                    QueuedInput {
                        text: rename_command(&m.name),
                        auto: true,
                        ..QueuedInput::default()
                    },
                );
            }
        }
        self.save_managed().await;
        log!("brought {} back", named(&m.name, session_id));
        // Brought back with --effort: after /clear, its transcript says no effort level, nor does the screen for long.
        self.started_with_effort(session_id, h.effort.as_deref().and_then(effort_of))
            .await;
        self.refresh_wait().await;
        self.flush_waiting_inputs();
        asleep_result(session_id)
    }

    /// After a restart: goes on with the sessions that were coming back, and those with inputs not tried yet.
    pub fn wake_interrupted(self: &Arc<Self>) {
        let ids: Vec<String> = {
            let interrupted = self.asleep().interrupted.lock().unwrap();
            let mg = self.managed();
            mg.all()
                .filter(|m| {
                    m.hibernated.as_ref().is_some_and(|h| {
                        interrupted.contains_key(&m.session_id)
                            || (h.resume_error.is_none() && mg.pending(&m.session_id) > 0)
                    })
                })
                .map(|m| m.session_id.clone())
                .collect()
        };
        for id in ids {
            drop(self.wake(&id));
        }
    }

    /// Waits for Claude Code's prompt box, answering the question about resuming an old, long session on the way.
    async fn prompt_shown(&self, terminal: &str) -> bool {
        let mut waited = Duration::ZERO;
        while waited < FORK_READY {
            sleep(Duration::from_millis(300)).await;
            waited += Duration::from_millis(300);
            let Ok(s) = self.launched.terminals.screen(terminal).await else {
                continue;
            };
            if resume_question_shown(&s.plain) {
                if let Err(e) = self.answer_resume_question(terminal).await {
                    log!(
                        "{}: could not answer the question about resuming {e}",
                        terminal_label(terminal),
                        e = aside(&e)
                    );
                }
                continue;
            }
            if typed_in_box(&s).is_some() {
                return true;
            }
        }
        false
    }

    // ---- forks and conversations opened again ----

    /// Forks a session started from Gasho: `claude --remote-control=<name> --resume <id> --fork-session` in its
    /// folder, in a new terminal (a session of Codex: fork_codex). The copy starts with the conversation so far; the
    /// session itself goes on as it was.
    /// Claude Code writes a fork's transcript only once something is recorded, so the copy is named with /rename right
    /// away: that names it in Claude Code too (the Remote Control name is set already), and its conversation can be
    /// read at once. The copy has Claude in Chrome when the session has it, or when `chrome` asks for it (a session
    /// forks itself to have its work checked in the browser: gasho-daemon session fork --chrome).
    pub(crate) async fn fork(
        self: &Arc<Self>,
        session_id: &str,
        name: Option<&str>,
        chrome: Option<bool>,
        account: Option<&str>,
    ) -> CommandResult {
        if self.codex.has(session_id) {
            let account =
                match self.account_to_start(Some(AgentKind::Codex), account, self.codex.account_of(session_id)) {
                    Ok(a) => a,
                    Err(e) => return error(e),
                };
            return self.fork_codex(session_id, name, chrome, Some(account)).await;
        }
        // One of Codex over codex-acp is forked there (session/fork), with its account or the one asked for.
        if self.codex_acp.has(session_id) {
            let account =
                match self.account_to_start(Some(AgentKind::Codex), account, self.codex_acp.account_of(session_id)) {
                    Ok(a) => a,
                    Err(e) => return error(e),
                };
            return self.fork_codex_acp(session_id, name, chrome, Some(account)).await;
        }
        if self.acp_has(session_id) {
            return self.fork_antigravity(session_id);
        }
        let Some(source) = self.managed().get(session_id).cloned() else {
            return error(
                "このセッションはフォークできません。フォークできるのは、Gasho が起動したセッションだけです。",
            );
        };
        let _starting = self.launched.starting.begin(&source.cwd);
        if !self.state.lock().unwrap().can_launch {
            return error(NO_TERMINAL);
        }
        let asked = name
            .filter(|n| !crate::js::trim(n).is_empty())
            .map(String::from)
            .unwrap_or_else(|| fork_name(&source.name));
        let checked = match session_name(&asked) {
            Ok(n) => n,
            Err(e) => return error(e),
        };
        // The source's account when none is asked for.
        let account = match self.account_to_start(None, account, self.claude_account_of(session_id)) {
            Ok(a) => a,
            Err(e) => return error(e),
        };
        let followed = self.conversation_state(session_id).await.and_then(|c| c.transcript);
        if followed.is_none() && find_transcript(&self.cfg.claude_dir, session_id).await.is_none() {
            return error(NOTHING_SAID);
        }
        let forked_at = now_ms();
        let with_chrome = chrome.unwrap_or(source.chrome);
        // A copy of a chat is a chat too.
        let chat = source.is_chat();
        if chat && with_chrome {
            return error("チャットのセッションは、Claude in Chrome つきではフォークできません。");
        }
        let source_id = session_id.to_string();
        // As the session itself would come back (merge.rs).
        let trust = source
            .account
            .as_ref()
            .is_some_and(|own| (source.trusted && *own == account) || self.trusted_before(own, &account, &source.cwd));
        let started = self
            .start_claude(
                &source.cwd,
                &checked,
                ClaudeStart {
                    claude_args: vec!["--resume".into(), session_id.into(), "--fork-session".into()],
                    trust: if trust { Trust::Unseen } else { Trust::No },
                    chrome: with_chrome,
                    chat,
                    // The copy gets its own id; never take the session it was forked from for it.
                    accept: Some(Arc::new(move |s: &str| s != source_id)),
                    resuming: true,
                    account: Some(account.clone()),
                    options: source.start_options(),
                },
                None,
            )
            .await;
        let started = match started {
            Ok(s) => s,
            // Only the launcher asks whether to trust a folder; a fork does not.
            Err(f) if f.needs_trust.is_some() && !f.fork => {
                return error(
                    "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度フォークしてください。",
                );
            }
            Err(f) => return error(f.error),
        };
        let (fork_id, terminal, pid) = (started.session_id.clone(), started.terminal.clone(), started.pid);
        self.remember_fork(&fork_id, forked_at);
        self.save_token_days();
        let mut warnings: Vec<String> = Vec::new();
        if started.mcp_declined {
            warnings.push(MCP_DECLINED.into());
        }
        let mut resume_asked = started.resume_asked;
        // Claude Code shows the prompt box once it has loaded the conversation (the question about an old session may
        // come first). Nothing else types into the copy yet: Gasho takes it on only below.
        let mut ready = false;
        let mut waited = Duration::ZERO;
        while waited < FORK_READY && !ready {
            sleep(Duration::from_millis(300)).await;
            waited += Duration::from_millis(300);
            let Ok(s) = self.launched.terminals.screen(&terminal).await else {
                continue;
            };
            if resume_question_shown(&s.plain) {
                match self.answer_resume_question(&terminal).await {
                    Ok(answered) => resume_asked |= answered,
                    // The copy has no id yet: its terminal, in the files of the log.
                    Err(e) => log!(
                        "{}: could not answer the question about resuming {e}",
                        by_name(&checked, &terminal_label(&terminal)),
                        e = aside(&e)
                    ),
                }
                continue;
            }
            ready = typed_in_box(&s).is_some();
        }
        let rename = rename_command(&checked);
        let typed = if ready {
            self.type_input(&terminal, &rename, false, false, None)
                .await
                .unwrap_or(TypeResult::NotTyped)
        } else {
            TypeResult::NotTyped
        };
        if typed == TypeResult::Sent {
            let mut waited = Duration::ZERO;
            while waited < FORK_TRANSCRIPT {
                if find_transcript(&self.cfg.claude_dir, &fork_id).await.is_some() {
                    break;
                }
                sleep(Duration::from_millis(250)).await;
                waited += Duration::from_millis(250);
            }
            self.read_whole_when_written(&fork_id).await;
        }
        {
            let mut copy = ManagedSession::new(&fork_id, &terminal, pid, &source.cwd, &checked);
            copy.fork_of = Some(session_id.into());
            copy.rest.insert("forkedAt".into(), forked_at.into());
            copy.chrome = with_chrome;
            copy.profile.clone_from(&source.profile);
            copy.reads_attachments = started.reads_attachments;
            copy.account = Some(account);
            copy.set_start_options(source.start_options());
            copy.switched = source.switched;
            let mut mg = self.managed();
            mg.add(copy);
            if typed != TypeResult::Sent {
                // Until Claude Code records something, the copy shows no conversation in Gasho.
                let unsure = typed == TypeResult::Unsure;
                mg.enqueue(
                    &fork_id,
                    QueuedInput {
                        text: rename,
                        entered: unsure,
                        entered_at: unsure.then(|| Int(now_ms())),
                        ..QueuedInput::default()
                    },
                );
                warnings.push("フォークした会話は、Claude Code が書き出すまで Gasho に出ません。書き出させるための /rename を待たせてあり、送れたら出ます。".into());
            }
        }
        self.save_managed().await;
        log!(
            "forked {} as \"{}\" ({fork_id})",
            named(&source.name, session_id),
            aside(&checked)
        );
        if resume_asked {
            warnings.push(FORK_RESUME_ASKED.into());
        }
        self.refresh_wait().await;
        with_warnings(asleep_result(&fork_id), &warnings)
    }

    /// The conversations of a folder that no session has open now: Claude Code's (see past_conversations) and Codex's
    /// (see codex_history).
    async fn history(self: &Arc<Self>, cwd: &str, subfolders: bool) -> CommandResult {
        let open = self.state.lock().unwrap().tracked.keys().cloned().collect();
        let folder = resolve(Path::new(cwd)).to_string_lossy().into_owned();
        let (claude, codex, antigravity) = tokio::join!(
            past_conversations(&self.cfg.claude_dir, &folder, subfolders, &open, HISTORY_LIMIT),
            self.codex_history(&folder, subfolders),
            self.antigravity_history(&folder, subfolders)
        );
        let others = codex.into_iter().chain(antigravity).collect();
        CommandResult {
            history: Some(merged(claude, others, HISTORY_LIMIT)),
            ..result(true)
        }
    }

    /// Opens a conversation that no Claude Code has open again, in its folder, as a session started from Gasho:
    /// `claude --remote-control=<name> --resume <id>` in a new terminal. Its name is the conversation's (see
    /// conversation_facts); without one, it is named after its next message, as a new session is. One Claude Code has
    /// no transcript for is looked for among Codex's threads (resume_codex): nothing in the request tells them apart.
    pub(crate) async fn resume(self: &Arc<Self>, session_id: &str, account: Option<&str>) -> CommandResult {
        // Not by an id it had before /clear: that is another conversation, which is opened here.
        if self.managed().get(session_id).is_some_and(|m| m.hibernated.is_some()) {
            // With an account asked for, it wakes with that one: so is one whose account was logged out picked again.
            if account.is_some() {
                let picked = match self.account_to_start(None, account, None) {
                    Ok(a) => a,
                    Err(e) => return error(e),
                };
                self.give_account(session_id, Some(picked));
                self.save_managed().await;
            }
            return self.wake_asked(session_id);
        }
        // A session of Codex goes on with its account; one of Antigravity too, or with the one asked for. Qwen Code's
        // sessions pick none.
        let agent = if self.codex.has(session_id) {
            Some(AgentKind::Codex)
        } else {
            Some(
                self.acp_of(session_id)
                    .map_or(AgentKind::Antigravity, |a| a.flavor().kind),
            )
        };
        if self.codex.has(session_id) || self.acp_has(session_id) {
            let picked = match self.account_to_start(agent, account, None) {
                Ok(a) => a,
                Err(e) => return error(e),
            };
            if self.antigravity.has(session_id)
                && account.is_some()
                && let Err(e) = self.antigravity.set_account(session_id, Some(picked)).await
            {
                return error(e);
            }
        }
        // Hibernated, it is loaded again, as Claude Code's is woken above.
        if self.codex.has(session_id) {
            self.codex.wake(session_id);
            return asleep_result(session_id);
        }
        if let Some(acp) = self.acp_of(session_id) {
            acp.wake(session_id);
            return asleep_result(session_id);
        }
        let open = self.state.lock().unwrap().tracked.contains_key(session_id);
        let file = find_transcript(&self.cfg.claude_dir, session_id).await;
        if file.is_none() && !open {
            let picked = match account {
                Some(_) => match self.account_to_start(Some(AgentKind::Codex), account, None) {
                    Ok(a) => Some(a),
                    Err(e) => return error(e),
                },
                None => None,
            };
            // Antigravity's conversations are those agy listed last (session/list); the rest may be Codex's.
            if let Some(r) = self.resume_antigravity(session_id, account).await {
                return r;
            }
            return self.resume_codex(session_id, picked).await;
        }
        if !self.state.lock().unwrap().can_launch {
            return error(NO_TERMINAL);
        }
        // Open in two processes, the conversation would be written by both.
        if open {
            return error("この会話は、いま別の Claude Code が開いています。");
        }
        let facts = match file {
            Some(file) => conversation_facts(&file).await.ok().flatten(),
            None => None,
        };
        let Some(facts) = facts else {
            return error(NO_RECORD);
        };
        let _starting = self.launched.starting.begin(&facts.cwd);
        if !tokio::fs::metadata(&facts.cwd).await.is_ok_and(|m| m.is_dir()) {
            return error(format!("会話のフォルダーがありません：{}", facts.cwd));
        }
        let titled = facts.title.as_deref().and_then(title_name);
        let name = titled.clone().unwrap_or_else(|| {
            format!(
                "{}-gasho",
                Path::new(&facts.cwd)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            )
        });
        // A chat's conversation is opened again as a chat, also once its record is gone.
        let chat = self.launched.chat_folders.contains(&facts.cwd);
        // The account it last ran with, when a session of Gasho's had it.
        let account = match self.account_to_start(None, account, self.claude_account_of(session_id)) {
            Ok(a) => a,
            Err(e) => return error(e),
        };
        let started = self
            .start_claude(
                &facts.cwd,
                &name,
                ClaudeStart {
                    claude_args: vec!["--resume".into(), session_id.into()],
                    resuming: true,
                    chat,
                    account: Some(account.clone()),
                    ..ClaudeStart::default()
                },
                None,
            )
            .await;
        let started = match started {
            Ok(s) => s,
            // Only the launcher asks whether to trust a folder.
            Err(f) if f.needs_trust.is_some() && !f.fork => {
                return error(
                    "このフォルダーは、もう Claude Code に信頼されていません。「新しいセッション」でこのフォルダーを選んで信頼してから、もう一度開いてください。",
                );
            }
            Err(f) => return error(f.error),
        };
        let id = started.session_id.clone();
        let mut m = ManagedSession::new(&id, &started.terminal, started.pid, &facts.cwd, &name);
        m.auto_name = titled.is_none();
        m.account = Some(account);
        // A conversation a Reaction started stays its, opened again.
        m.reaction_id = self.reaction_that_started(session_id);
        if chat {
            m.profile = Some("chat".into());
            m.reads_attachments = started.reads_attachments;
        }
        self.managed().add(m);
        self.save_managed().await;
        log!("resumed {session_id} as \"{}\" ({id})", aside(&name));
        let mut warnings: Vec<String> = Vec::new();
        if started.mcp_declined {
            warnings.push(MCP_DECLINED.into());
        }
        if started.resume_asked {
            warnings.push(RESUME_ASKED.into());
        }
        self.refresh_wait().await;
        // Also when that refresh failed: a session /clear took away from this conversation has it among its earlier ids
        // no longer, and a page still told it does goes on to that session instead.
        self.emit_sessions();
        with_warnings(asleep_result(&id), &warnings)
    }
}

/// Whether the Claude Code a hibernated session last ran in still has its conversation open. Its PID alone does not
/// tell: after a long sleep another process, even another Claude Code, may have been given that number.
fn still_runs(pid: i64, id: &str, rows: &[AgentRow]) -> bool {
    is_alive(pid)
        && rows
            .iter()
            .any(|r| r.pid == Some(Int(pid)) && r.session_id.as_deref() == Some(id))
}

mod merge;
mod orchestrate;
mod switch;
#[cfg(all(test, unix))]
mod tests;
