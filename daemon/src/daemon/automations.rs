// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs the automations (4rtofl/Gasho.Epic#251; Gasho.Hub's docs/automations.md): every minute, reads GitHub for the
// repositories they watch and looks at the times of those of a schedule, and for each event not done with yet, starts
// a session in its folder and sends the prompt; as often, for the sessions that stopped (stopped.rs). A run keeps the
// session's reply to it once its turn ends (its Stop).
// Also answers the Gasho server (automation.set, automation.runs; the Reactions' messages are reactions.rs's) and the
// control socket (`gasho-daemon automation`), and tells the Gasho server the list and the runs.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    Automation, AutomationFolder, AutomationRun, AutomationSkip, AutomationTrigger, CommandResult, DaemonToHub,
    HubToDaemon, Int,
};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use super::Daemon;
use super::reactions::DRAFT_NOT_RUN;
use crate::automations::{
    DAILY_LIMIT, Event, Events, KEPT_MS, Kind, OVERLAP_MS, PER_AUTOMATION_DAILY_LIMIT, Store, check, check_emoji,
    check_name, definition, fill, filter_ok, github, matches, outsiders, repo_of, runs_for, schedule, summary_of,
};
use crate::control::failure;
use crate::launch::{InputFrom, Switches, error, result};
use crate::log;
use crate::managed::random_hex;
use crate::util::{aside, by_name, now_ms};

/// How often GitHub and the times are looked at.
pub(super) const AUTOMATIONS_EVERY: Duration = Duration::from_secs(60);
/// The runs automation.runs gives when it does not say how many.
const RUNS_DEFAULT: usize = 100;
pub(super) const NO_SUCH: &str = "その自動処理はありません。";
/// How long after a run its session is looked for, to tell that it ended before its reply (see finish_gone_runs): a
/// run of an older version, whose session ended long ago, is noted ended without being told again.
const TELL_ENDED_MS: i64 = 24 * 3600 * 1000;

/// The automations, as kept in the state folder, and what the daemon keeps of them while it runs.
pub(crate) struct Automations {
    store: Mutex<Store>,
    /// A look at GitHub is under way: the next one waits for the one after.
    looking: AtomicBool,
    /// …and one at the sessions that stopped: apart, for someone waits for those, and GitHub may answer late.
    looking_at_stops: AtomicBool,
    /// The sessions of both are started one at a time, so that together they keep to the day's limit.
    starting: AsyncMutex<()>,
    /// The list as last sent to the Gasho server: the same is not sent again.
    sent: Mutex<String>,
    /// The sessions of the conversations are started or opened again one at a time (reactions.rs).
    pub(super) chatting: AsyncMutex<()>,
    /// The automations being made (automation.create) while their conversation's session starts: id → name.
    pub(super) making: Mutex<BTreeMap<String, String>>,
    /// The tests' stand-in for starting a session: what would have been started (folder, name, prompt, chrome).
    #[cfg(test)]
    pub(super) started: Mutex<Option<Vec<Started>>>,
    /// The tests' stand-in for the sessions of the conversations: those started (folder, name, opened again from), and
    /// those removed.
    #[cfg(test)]
    pub(super) chats: Mutex<Option<Vec<Chat>>>,
    #[cfg(test)]
    pub(super) removed_chats: Mutex<Vec<String>>,
    /// The automation each of those started was said to be the conversation of while it started (SessionInfo's).
    #[cfg(test)]
    pub(super) chat_views: Mutex<Vec<Option<String>>>,
}

/// A session the tests' stand-in would have started: folder, name, prompt, and whether with Claude in Chrome.
#[cfg(test)]
pub(crate) type Started = (String, String, String, bool);

/// A conversation's session the tests' stand-in would have started: folder, name, and the conversation opened again.
#[cfg(test)]
pub(crate) type Chat = (String, String, Option<String>);

impl Automations {
    pub(crate) fn load(state_dir: &std::path::Path) -> Automations {
        Automations {
            store: Mutex::new(Store::load(state_dir)),
            looking: AtomicBool::new(false),
            looking_at_stops: AtomicBool::new(false),
            starting: AsyncMutex::new(()),
            sent: Mutex::new(String::new()),
            chatting: AsyncMutex::new(()),
            making: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            started: Mutex::new(None),
            #[cfg(test)]
            chats: Mutex::new(None),
            #[cfg(test)]
            removed_chats: Mutex::new(Vec::new()),
            #[cfg(test)]
            chat_views: Mutex::new(Vec::new()),
        }
    }
}

/// An automation's definition, as automation.add and automation.update give it.
struct Definition {
    trigger: AutomationTrigger,
    folder: AutomationFolder,
    prompt: String,
    chrome: Option<bool>,
}

/// An emoji as automation.add and automation.update give it (`emoji`): absent keeps the one there is (None), null or
/// "" takes it away (Some(None)).
fn emoji_of(v: &Value) -> Result<Option<Option<String>>, String> {
    match v.get("emoji") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(e)) if e.is_empty() => Ok(Some(None)),
        Some(Value::String(e)) => match check_emoji(e) {
            Some(why) => Err(why),
            None => Ok(Some(Some(e.clone()))),
        },
        Some(_) => Err("絵文字は文字で指定してください。".into()),
    }
}

/// The session.launch of the control socket that starts the session of the automation `automation`'s run, marked as
/// its (SessionInfo.reactionId).
fn launch_request(automation: &str, cwd: &str, name: &str, chrome: bool) -> Value {
    let mut launch = json!({ "op": "session.launch", "cwd": cwd, "name": name, "reactionId": automation });
    if chrome {
        launch["chrome"] = json!(true);
    }
    launch
}

/// An event that starts an automation.
pub(super) struct Due {
    pub(super) automation: String,
    pub(super) event: Event,
}

impl Daemon {
    pub(super) fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.automations.store.lock().unwrap()
    }

    /// The automation that started the conversation `session_id` when it ran (SessionInfo.reactionId): that of the
    /// session Gasho keeps of it, else that of a run kept that started it (one whose record is gone, opened again).
    pub(crate) fn reaction_that_started(&self, session_id: &str) -> Option<String> {
        let kept = self.managed().find(session_id).and_then(|m| m.reaction_id.clone());
        kept.or_else(|| self.store().started_by(session_id))
    }

    /// Tells the Gasho server the list, when it has changed since it was last told.
    pub(super) fn emit_automations(&self) {
        self.follow_chat_ids();
        if !self.hub.connected() {
            return;
        }
        let automations = self.store().automations.clone();
        let Ok(json) = serde_json::to_string(&automations) else {
            return;
        };
        {
            let mut sent = self.automations.sent.lock().unwrap();
            if *sent == json {
                return;
            }
            *sent = json;
        }
        self.hub.send(DaemonToHub::Automations { automations });
    }

    /// Connected again: the Gasho server is told the list again.
    pub(super) fn automations_on_ready(&self) {
        self.automations.sent.lock().unwrap().clear();
    }

    /// Tells the Gasho server a run, recorded or ended (automationRun).
    fn emit_run(&self, run: AutomationRun) {
        if self.hub.connected() {
            self.hub.send(DaemonToHub::AutomationRun { run });
        }
    }

    /// A turn of a session ended (its Stop hook, with Claude's reply): the run that started the session, if it waits
    /// for that, keeps the reply and the time, and is told again.
    pub(super) fn automation_turn_ended(&self, session_id: &str, payload: &Value) {
        let reply = payload
            .get("last_assistant_message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let run = {
            let mut s = self.store();
            let run = s.finish_run(session_id, summary_of(reply), now_ms());
            if run.is_some() {
                s.save_runs();
            }
            run
        };
        if let Some(run) = run {
            log!(
                "automation {}: its session {session_id} replied",
                by_name(&run.name, &run.automation_id)
            );
            self.emit_run(run);
        }
    }

    /// The runs whose session ended or was removed before it replied: noted ended then, without a summary, so that
    /// they do not look at work forever. Those of the last TELL_ENDED_MS are told again.
    fn finish_gone_runs(&self) {
        let waiting: Vec<String> = {
            let s = self.store();
            s.runs
                .iter()
                .filter(|r| r.finished_at.is_none() && r.skipped.is_none())
                .filter_map(|r| r.session_id.clone())
                .collect()
        };
        if waiting.is_empty() {
            return;
        }
        let gone: Vec<String> = {
            let mg = self.managed();
            waiting.into_iter().filter(|id| mg.find(id).is_none()).collect()
        };
        if gone.is_empty() {
            return;
        }
        let now = now_ms();
        let ended: Vec<AutomationRun> = {
            let mut s = self.store();
            let ended: Vec<AutomationRun> = gone.iter().filter_map(|id| s.finish_run(id, None, now)).collect();
            s.save_runs();
            ended
        };
        for run in ended.into_iter().filter(|r| r.at.0 >= now - TELL_ENDED_MS) {
            log!(
                "automation {}: its session ended before it replied",
                by_name(&run.name, &run.automation_id)
            );
            self.emit_run(run);
        }
    }

    // ---- reading GitHub and the times, and starting sessions ----

    /// Looks at the events once: does nothing while the last look goes on.
    pub(super) async fn look_at_automations(self: &Arc<Self>) {
        if self.automations.looking.swap(true, Ordering::SeqCst) {
            return;
        }
        self.finish_gone_runs();
        let due = self.due_events(now_ms()).await;
        for d in due {
            self.run_automation(d).await;
        }
        self.automations.looking.store(false, Ordering::SeqCst);
    }

    /// Looks at the sessions that stopped once (stopped.rs): does nothing while the last look goes on.
    pub(super) async fn look_at_stops(self: &Arc<Self>) {
        if self.automations.looking_at_stops.swap(true, Ordering::SeqCst) {
            return;
        }
        for d in self.stopped_sessions(now_ms()) {
            self.run_automation(d).await;
        }
        self.automations.looking_at_stops.store(false, Ordering::SeqCst);
    }

    /// The events not done with yet that start an enabled automation, the oldest first; the repositories' times of
    /// reading are kept, and the errors of reading told.
    async fn due_events(&self, now: i64) -> Vec<Due> {
        let (automations, read) = {
            let s = self.store();
            (
                s.automations
                    .iter()
                    .filter(|a| a.enabled && definition(a).is_some())
                    .cloned()
                    .collect::<Vec<_>>(),
                s.events.read.clone(),
            )
        };
        let trigger = |a: &Automation| a.trigger.clone().unwrap_or(AutomationTrigger::Unrecognized);
        let mut found: Vec<(Automation, Event)> = Vec::new();
        for a in &automations {
            if let AutomationTrigger::Schedule { at, days } = &trigger(a)
                && let Some(t) = schedule::latest(at, days.as_deref(), now)
            {
                let event = Event {
                    key: format!("schedule:{t}"),
                    kind: Kind::Schedule,
                    at: t,
                    ..Event::default()
                };
                found.push((a.clone(), event));
            }
        }
        let mut by_repo: BTreeMap<String, Vec<(&Automation, AutomationTrigger)>> = BTreeMap::new();
        for a in &automations {
            let t = trigger(a);
            if let Some(repo) = repo_of(&t) {
                by_repo
                    .entry(repo.to_ascii_lowercase())
                    .or_default()
                    .push((a, t.clone()));
            }
        }
        let mut errors: Vec<(String, Option<String>)> = Vec::new();
        let mut reads: Vec<(String, i64)> = Vec::new();
        for (repo, list) in by_repo {
            // From the last read (less what the search may list late), or from the first automation's start.
            let since = read
                .get(&repo)
                .copied()
                .unwrap_or_else(|| list.iter().map(|(a, _)| a.active_since.0).min().unwrap_or(now))
                - OVERLAP_MS;
            let has = |f: fn(&AutomationTrigger) -> bool| list.iter().any(|(_, t)| f(t));
            let wants = github::Wants {
                updates: has(|t| matches!(t, AutomationTrigger::Review { .. } | AutomationTrigger::Comment { .. })),
                checks: has(|t| matches!(t, AutomationTrigger::Checks { .. })),
                requests: has(|t| matches!(t, AutomationTrigger::ReviewRequest { .. })),
            };
            let name = repo_of(&list[0].1).unwrap_or(&repo).to_string();
            match github::read(&self.cfg.gh_bin, &name, since, now, wants).await {
                Ok(r) => {
                    // Reviews and comments as far back as the events done with are kept (KEPT_MS): those of the issues
                    // and pull requests after a whole page are older than where the read went on from. The checks
                    // only from where the read began: their time is the last check's end, which moves on (a check run
                    // again) after the event was done with, and it would be done again once that is forgotten.
                    let from = |e: &Event| match e.kind {
                        Kind::Checks => since,
                        _ => since.min(now - KEPT_MS),
                    };
                    for e in r.events.into_iter().filter(|e| e.at >= from(e)) {
                        for (a, _) in list.iter().filter(|(_, t)| matches(t, &e)) {
                            found.push(((*a).clone(), e.clone()));
                        }
                    }
                    reads.push((repo, r.until));
                    errors.extend(list.iter().map(|(a, _)| (a.id.clone(), None)));
                }
                Err(e) => {
                    log!("automations: cannot read {name} on GitHub: {e}", e = aside(&e));
                    let said = format!("GitHub を読めません：{}", e.chars().take(300).collect::<String>());
                    errors.extend(list.iter().map(|(a, _)| (a.id.clone(), Some(said.clone()))));
                }
            }
        }
        let due = {
            let mut s = self.store();
            for (repo, until) in reads {
                s.events.read.insert(repo, until);
            }
            let mut changed = false;
            for (id, e) in errors {
                if let Some(a) = s.automations.iter_mut().find(|a| a.id == id)
                    && a.error != e
                {
                    a.error = e;
                    changed = true;
                }
            }
            if changed {
                s.save_automations();
            }
            s.events.prune(now);
            s.save_events();
            let mut due: Vec<Due> = found
                .into_iter()
                .filter(|(a, e)| e.at >= a.active_since.0 && !s.events.done.contains_key(&Events::key(&a.id, &e.key)))
                .map(|(a, e)| Due {
                    automation: a.id,
                    event: e,
                })
                .collect();
            due.sort_by_key(|d| d.event.at);
            due
        };
        self.emit_automations();
        due
    }

    /// Runs an automation on an event: notes it done (before anything else, so that it is run once also if gasho-daemon
    /// stops meanwhile), then starts the session, or records why not.
    pub(super) async fn run_automation(self: &Arc<Self>, due: Due) {
        let _one = self.automations.starting.lock().await;
        // The person may have answered since the look, or the session have gone on: nothing is to be done for it.
        if due.event.kind == Kind::Session && !self.still_stopped(&due.event).await {
            return;
        }
        let automation = {
            let mut s = self.store();
            // Paused, changed or removed since the events were read: as it is now.
            let Some(a) = s
                .automations
                .iter()
                .find(|a| a.id == due.automation && a.enabled && due.event.at >= a.active_since.0)
                .cloned()
            else {
                return;
            };
            let key = Events::key(&a.id, &due.event.key);
            if s.events.done.contains_key(&key) {
                return;
            }
            s.events.done.insert(key, due.event.at);
            s.save_events();
            a
        };
        self.start_run(&automation, &due.event).await;
    }

    /// Starts the session of an automation (one that is defined) on an event, or records why not, and tells the run.
    pub(super) async fn start_run(self: &Arc<Self>, automation: &Automation, e: &Event) -> AutomationRun {
        let now = now_ms();
        let midnight = schedule::midnight(now);
        let (started_today, started_by_it, outsider) = {
            let s = self.store();
            let insiders_only = s.insiders_only.contains(&automation.id);
            (
                s.started_since(midnight),
                s.started_since_by(&automation.id, midnight),
                definition(automation).is_some_and(|(t, _, _)| outsiders(t, insiders_only, e)),
            )
        };
        let (folder, prompt) = match definition(automation) {
            Some((_, folder, prompt)) => (folder.clone(), prompt.to_string()),
            None => (AutomationFolder::Unrecognized, String::new()),
        };
        let mut run = AutomationRun {
            id: random_hex(8),
            automation_id: automation.id.clone(),
            name: automation.name.clone(),
            at: Int(now),
            event: e.protocol(),
            cwd: None,
            session_id: None,
            skipped: None,
            error: None,
            summary: None,
            finished_at: None,
        };
        if outsider {
            // No kind of skip of its own: the screens and a version before read those there are.
            run.skipped = Some(AutomationSkip::LaunchFailed);
            run.error = Some("外の人の出来事なので見送りました。".into());
        } else if started_today >= DAILY_LIMIT {
            run.skipped = Some(AutomationSkip::DailyLimit);
            run.error = Some(format!(
                "今日はもう {DAILY_LIMIT} 個のセッションを起動したので、見送りました。"
            ));
        } else if started_by_it >= PER_AUTOMATION_DAILY_LIMIT {
            run.skipped = Some(AutomationSkip::DailyLimit);
            run.error = Some(format!(
                "この自動処理は今日もう {PER_AUTOMATION_DAILY_LIMIT} 個のセッションを起動したので、見送りました。"
            ));
        } else {
            match self.automation_folder(&folder, e) {
                Err(why) => {
                    run.skipped = Some(AutomationSkip::NoWorktree);
                    run.error = Some(why);
                }
                Ok(cwd) => {
                    run.cwd = Some(cwd.clone());
                    let name = match e.number {
                        Some(n) => format!("{} #{n}", automation.name),
                        None => automation.name.clone(),
                    };
                    let name: String = name.chars().take(60).collect();
                    match self
                        .start_automation_session(
                            &automation.id,
                            &cwd,
                            &name,
                            &fill(&prompt, e),
                            automation.chrome == Some(true),
                        )
                        .await
                    {
                        Ok((id, warning)) => {
                            run.session_id = Some(id);
                            run.error = warning;
                        }
                        Err(why) => {
                            run.skipped = Some(AutomationSkip::LaunchFailed);
                            run.error = Some(why);
                        }
                    }
                }
            }
        }
        log!(
            "automation {} on {}: {}",
            by_name(&automation.name, &automation.id),
            e.key,
            match (&run.session_id, &run.error) {
                (Some(id), _) => format!("started session {id}"),
                (None, Some(why)) => format!("not started ({})", aside(why)),
                (None, None) => "not started".into(),
            }
        );
        {
            let mut s = self.store();
            s.add_run(run.clone());
            s.save_runs();
            s.save_automations();
        }
        self.emit_automations();
        self.emit_run(run.clone());
        run
    }

    /// The folder to start in: the automation's own, that of the session that stopped, or the worktree that has the
    /// pull request's branch checked out among those of the registered repositories. Err: why there is none (no
    /// worktree is made for it).
    fn automation_folder(&self, folder: &AutomationFolder, e: &Event) -> Result<String, String> {
        let (repo, branch) = match folder {
            AutomationFolder::Path(p) => return Ok(p.clone()),
            AutomationFolder::Worktree | AutomationFolder::Unrecognized => {
                (e.repo.clone().unwrap_or_default(), e.branch.clone().unwrap_or_default())
            }
        };
        if e.kind == Kind::Session {
            let cwd = e.cwd.clone().unwrap_or_default();
            return if std::path::Path::new(&cwd).is_dir() {
                Ok(cwd)
            } else {
                Err(format!("止まったセッションのフォルダーがありません：{cwd}"))
            };
        }
        if e.fork {
            return Err(format!(
                "fork の PR なので、ブランチ {branch} の worktree は探しませんでした。"
            ));
        }
        let s = self.state.lock().unwrap();
        let registered: Vec<_> = s
            .registered_repos
            .iter()
            .filter(|r| {
                r.github
                    .as_ref()
                    .is_some_and(|g| format!("{}/{}", g.owner, g.name).eq_ignore_ascii_case(&repo))
            })
            .collect();
        if registered.is_empty() {
            return Err(format!("{repo} のリポジトリが Gasho に登録されていません。"));
        }
        registered
            .iter()
            .flat_map(|r| &r.worktrees)
            .find(|w| w.branch.as_deref() == Some(branch.as_str()))
            .map(|w| w.path.clone())
            .ok_or_else(|| format!("ブランチ {branch} の worktree がありません。"))
    }

    /// Starts a session in `cwd` as `gasho-daemon session launch` does (the Gasho server's default effort level and
    /// model; with Claude in Chrome when `chrome`), without answering Claude Code's question whether to trust the folder (a pull request's branch may
    /// bring settings of its own), and sends the prompt. The session is marked as the automation `automation`'s
    /// (SessionInfo.reactionId). The session's id, and what went wrong with the prompt.
    async fn start_automation_session(
        self: &Arc<Self>,
        automation: &str,
        cwd: &str,
        name: &str,
        prompt: &str,
        chrome: bool,
    ) -> Result<(String, Option<String>), String> {
        #[cfg(test)]
        if let Some(started) = self.automations.started.lock().unwrap().as_mut() {
            started.push((cwd.into(), name.into(), prompt.into(), chrome));
            return Ok((format!("s{}", started.len()), None));
        }
        let r = self.on_control(launch_request(automation, cwd, name, chrome)).await;
        let id = match r.get("sessionId").and_then(Value::as_str) {
            Some(id) if r.get("ok") == Some(&Value::Bool(true)) => id.to_string(),
            _ => {
                let said = r
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("起動できませんでした。");
                let asks = r.get("needsTrust") == Some(&Value::Bool(true));
                return Err(if asks && said != crate::fork_mark::UNCONFIRMED {
                    "Claude Code がこのフォルダーをまだ信頼していないので、起動しませんでした。".into()
                } else {
                    said.to_string()
                });
            }
        };
        let request_id = format!("automation-{}", random_hex(8));
        let sent = self
            .input_from(
                &request_id,
                &id,
                prompt,
                Switches::default(),
                Vec::new(),
                InputFrom::Automation,
            )
            .await;
        Ok((
            id,
            (!sent.ok).then(|| sent.error.unwrap_or_else(|| "文を送れませんでした。".into())),
        ))
    }

    // ---- the Gasho server ----

    /// Answers automation.set and automation.runs, and the Reactions' messages (reactions.rs); gives back the rest.
    pub(super) fn on_automation_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let m = self.on_reaction_message(m)?;
        let (request_id, r) = match m {
            HubToDaemon::AutomationSet {
                request_id,
                id,
                enabled,
            } => {
                let r = self
                    .toggle_automation(&id, enabled)
                    .map_or_else(error, |_| result(true));
                (request_id, r)
            }
            HubToDaemon::AutomationRuns { request_id, id, limit } => {
                let limit = limit.map_or(RUNS_DEFAULT, |l| l.0.clamp(1, 500) as usize);
                let r = CommandResult {
                    automation_runs: Some(self.store().runs_of(id.as_deref(), limit)),
                    ..result(true)
                };
                (request_id, r)
            }
            m => return Some(m),
        };
        self.hub.send(DaemonToHub::CommandResult { request_id, result: r });
        None
    }

    /// Pauses or resumes the automation `id` (or of that name); resumed, it starts on the events from now on only. A
    /// draft is not resumed: it has nothing to run on.
    fn toggle_automation(&self, id: &str, enabled: bool) -> Result<Automation, String> {
        let a = {
            let mut s = self.store();
            let i = s.find(id).ok_or(NO_SUCH)?;
            let a = &mut s.automations[i];
            if enabled && a.draft == Some(true) {
                return Err(DRAFT_NOT_RUN.into());
            }
            if a.enabled != enabled {
                a.enabled = enabled;
                if enabled {
                    a.active_since = Int(now_ms());
                }
                log!(
                    "automation {} {}",
                    by_name(&a.name, &a.id),
                    if enabled { "resumed" } else { "paused" }
                );
            }
            let a = a.clone();
            s.save_automations();
            a
        };
        self.emit_automations();
        Ok(a)
    }

    // ---- the control socket (`gasho-daemon automation`) ----

    /// An automation.* request of the control socket (control.rs has checked its fields).
    pub(crate) async fn on_automation_control(self: &Arc<Self>, op: &str, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let answer = match op {
            "automation.list" => {
                let now = now_ms();
                let st = self.store();
                Ok(json!({
                    "automations": st.automations,
                    // Always so now; said for the callers that read them (an older skill).
                    "active": true,
                    "reviewRequestActive": true,
                    "dailyLimit": DAILY_LIMIT,
                    "dailyLimitEach": PER_AUTOMATION_DAILY_LIMIT,
                    "startedToday": st.started_since(schedule::midnight(now)),
                }))
            }
            "automation.add" => self.add_automation(req.get("automation").unwrap_or(&Value::Null)).await,
            "automation.update" => {
                self.update_automation(&s("id"), req.get("automation").unwrap_or(&Value::Null))
                    .await
            }
            "automation.set" => self
                .toggle_automation(&s("id"), req.get("enabled") == Some(&Value::Bool(true)))
                .map(|a| json!({ "automation": a })),
            "automation.remove" => self.remove_automation(&s("id")).await.map(|a| json!({ "removed": a })),
            "automation.runs" => {
                let st = self.store();
                let id = req.get("id").and_then(Value::as_str);
                match id.map(|id| st.find(id)) {
                    Some(None) => Err(NO_SUCH.to_string()),
                    found => {
                        let id = found.flatten().map(|i| st.automations[i].id.clone());
                        let limit = req
                            .get("limit")
                            .and_then(Value::as_u64)
                            .map_or(RUNS_DEFAULT, |l| l.clamp(1, 500) as usize);
                        Ok(json!({ "runs": st.runs_of(id.as_deref(), limit) }))
                    }
                }
            }
            _ => Err(format!("unknown op: {op}")),
        };
        match answer {
            Ok(Value::Object(mut o)) => {
                o.insert("ok".into(), json!(true));
                Value::Object(o)
            }
            Ok(_) => json!({ "ok": true }),
            Err(e) => failure(&e),
        }
    }

    /// The definition's fields (trigger, folder, prompt, chrome), checked with the name: its folders must be there.
    async fn definition_of(name: &str, v: &Value) -> Result<Definition, String> {
        let prompt = v.get("prompt").and_then(Value::as_str).unwrap_or_default().to_string();
        let trigger: AutomationTrigger = serde_json::from_value(v.get("trigger").cloned().unwrap_or_default())
            .map_err(|e| format!("出来事の指定が正しくありません：{e}"))?;
        let folder: AutomationFolder = serde_json::from_value(v.get("folder").cloned().unwrap_or_default())
            .map_err(|e| format!("フォルダーの指定が正しくありません：{e}"))?;
        if let Some(why) = check(name, &trigger, &folder, &prompt) {
            return Err(why);
        }
        // Not in `check`, which reads those kept too: they are not to leave the list.
        if let AutomationTrigger::Checks { author, .. } = &trigger
            && !filter_ok(author)
        {
            return Err("PR を立てた人は、改行の無い文字で指定してください。".into());
        }
        if let AutomationFolder::Path(p) = &folder
            && !tokio::fs::metadata(p).await.is_ok_and(|m| m.is_dir())
        {
            return Err(format!("フォルダーがありません：{p}"));
        }
        if let AutomationTrigger::Session { in_, .. } = &trigger
            && !tokio::fs::metadata(in_).await.is_ok_and(|m| m.is_dir())
        {
            return Err(format!("対象のセッションのフォルダーがありません：{in_}"));
        }
        let chrome = match v.get("chrome") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(true),
            Some(_) => return Err("chrome は true か false です。".into()),
        };
        Ok(Definition {
            trigger,
            folder,
            prompt,
            chrome,
        })
    }

    async fn add_automation(&self, v: &Value) -> Result<Value, String> {
        let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let Definition {
            trigger,
            folder,
            prompt,
            chrome,
        } = Self::definition_of(&name, v).await?;
        let emoji = emoji_of(v)?.flatten();
        let now = now_ms();
        let a = Automation {
            id: random_hex(4),
            name,
            emoji,
            draft: None,
            trigger: Some(trigger),
            folder: Some(folder),
            prompt: Some(prompt),
            chrome,
            enabled: v.get("enabled") != Some(&Value::Bool(false)),
            created_at: Int(now),
            active_since: Int(now),
            last_run_at: None,
            error: None,
            chat_session_id: None,
        };
        {
            let mut s = self.store();
            if s.automations.iter().any(|x| x.name == a.name) {
                return Err(format!("同じ名前の自動処理があります：{}", a.name));
            }
            s.insiders_only.insert(a.id.clone());
            s.automations.push(a.clone());
            s.save_automations();
        }
        log!("automation {} added", by_name(&a.name, &a.id));
        self.emit_automations();
        Ok(self.with_runs_for(a))
    }

    /// Changes an automation's definition: it starts on the events from now on only, as a new one does. A draft given
    /// a definition is a draft no more, and is enabled. Without a `trigger`, only the name and the emoji of a draft
    /// change (it stays a draft). `emoji`: absent keeps it, null or "" takes it away.
    async fn update_automation(&self, id: &str, v: &Value) -> Result<Value, String> {
        let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let defined = match v.get("trigger") {
            None | Some(Value::Null) => {
                if let Some(why) = check_name(&name) {
                    return Err(why);
                }
                None
            }
            Some(_) => Some(Self::definition_of(&name, v).await?),
        };
        let emoji = emoji_of(v)?;
        let a = {
            let mut s = self.store();
            let i = s.find(id).ok_or(NO_SUCH)?;
            // A draft given its definition is a new automation; one defined before stays as it was.
            let new = defined.is_some() && s.automations[i].draft == Some(true);
            if s.automations.iter().enumerate().any(|(j, x)| j != i && x.name == name) {
                return Err(format!("同じ名前の自動処理があります：{name}"));
            }
            let a = &mut s.automations[i];
            match defined {
                Some(d) => {
                    if a.draft.take().is_some() {
                        a.enabled = true;
                    }
                    a.trigger = Some(d.trigger);
                    a.folder = Some(d.folder);
                    a.prompt = Some(d.prompt);
                    a.chrome = d.chrome;
                    a.active_since = Int(now_ms());
                    a.error = None;
                }
                None if a.draft != Some(true) => {
                    return Err("出来事・フォルダー・送る文も指定してください。".into());
                }
                None => {}
            }
            a.name = name;
            if let Some(e) = emoji {
                a.emoji = e;
            }
            let a = a.clone();
            if new {
                s.insiders_only.insert(a.id.clone());
            }
            s.save_automations();
            a
        };
        log!("automation {} changed", by_name(&a.name, &a.id));
        self.emit_automations();
        Ok(self.with_runs_for(a))
    }

    /// The answer of automation.add and automation.update: the automation, and whose events start it.
    fn with_runs_for(&self, a: Automation) -> Value {
        let insiders_only = self.store().insiders_only.contains(&a.id);
        let who = definition(&a).and_then(|(t, _, _)| runs_for(t, insiders_only));
        let mut answer = json!({ "automation": a });
        if let Some(who) = who {
            answer["runsFor"] = json!(who);
        }
        answer
    }
}

#[cfg(all(test, unix))]
mod tests;
