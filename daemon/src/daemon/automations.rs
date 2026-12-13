// Runs the automations (4rtofl/Gasho.Epic#251; Gasho.Hub's docs/automations.md) while the Beta feature
// github-automations is enabled (those of a review requested, while review-request-automations is too): every minute, reads GitHub for the repositories they watch and looks at the times of
// those of a schedule, and for each event not done with yet, starts a session in its folder and sends the prompt. Also
// answers the Gasho server (automation.set, automation.runs) and the control socket (`gasho-daemon automation`), and
// tells the Gasho server the list.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    Automation, AutomationFolder, AutomationRun, AutomationSkip, AutomationTrigger, CommandResult, DaemonToHub,
    HubToDaemon, Int,
};
use serde_json::{Value, json};

use super::Daemon;
use super::beta::{GITHUB_AUTOMATIONS, REVIEW_REQUEST_AUTOMATIONS};
use crate::automations::{
    DAILY_LIMIT, Event, Events, KEPT_MS, Kind, OVERLAP_MS, Store, check, fill, github, matches, repo_of, schedule,
};
use crate::control::failure;
use crate::launch::{InputFrom, Switches, error, result};
use crate::log;
use crate::managed::random_hex;
use crate::util::now_ms;

/// How often GitHub and the times are looked at.
pub(super) const AUTOMATIONS_EVERY: Duration = Duration::from_secs(60);
/// The runs automation.runs gives when it does not say how many.
const RUNS_DEFAULT: usize = 100;
const NOT_ENABLED: &str = "自動処理は、Beta 機能「GitHub の出来事で起動する自動処理」が有効なときだけ使えます。";
const NO_SUCH: &str = "その自動処理はありません。";

/// The automations, as kept in the state folder, and what the daemon keeps of them while it runs.
pub(crate) struct Automations {
    store: Mutex<Store>,
    /// A look at GitHub is under way: the next one waits for the one after.
    looking: AtomicBool,
    /// The list as last sent to the Gasho server: the same is not sent again.
    sent: Mutex<String>,
    /// The tests' stand-in for starting a session: what would have been started (folder, name, prompt, chrome).
    #[cfg(test)]
    started: Mutex<Option<Vec<Started>>>,
}

/// A session the tests' stand-in would have started: folder, name, prompt, and whether with Claude in Chrome.
#[cfg(test)]
pub(crate) type Started = (String, String, String, bool);

impl Automations {
    pub(crate) fn load(state_dir: &std::path::Path) -> Automations {
        Automations {
            store: Mutex::new(Store::load(state_dir)),
            looking: AtomicBool::new(false),
            sent: Mutex::new(String::new()),
            #[cfg(test)]
            started: Mutex::new(None),
        }
    }
}

/// An automation's definition, as automation.add and automation.update give it.
struct Definition {
    name: String,
    trigger: AutomationTrigger,
    folder: AutomationFolder,
    prompt: String,
    chrome: Option<bool>,
}

/// An event that starts an automation.
struct Due {
    automation: String,
    event: Event,
}

impl Daemon {
    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.automations.store.lock().unwrap()
    }

    fn automations_on(&self) -> bool {
        self.beta_enabled(GITHUB_AUTOMATIONS)
    }

    /// Whether those of a review requested run (besides automations_on).
    fn review_requests_on(&self) -> bool {
        self.beta_enabled(REVIEW_REQUEST_AUTOMATIONS)
    }

    /// Whether the automation runs while the Beta features are as they are now (automations_on aside).
    fn runs_now(&self, a: &Automation) -> bool {
        a.enabled && (!matches!(a.trigger, AutomationTrigger::ReviewRequest { .. }) || self.review_requests_on())
    }

    /// Tells the Gasho server the list, while the Beta feature is enabled and it has changed since it was last told.
    pub(super) fn emit_automations(&self) {
        if !self.automations_on() || !self.hub.connected() {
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

    /// Connected again: the Gasho server is told the list again, once the feature is enabled.
    pub(super) fn automations_on_ready(&self) {
        self.automations.sent.lock().unwrap().clear();
    }

    // ---- reading GitHub and the times, and starting sessions ----

    /// Looks at the events once: does nothing while the Beta feature is not enabled, nor while the last look goes on.
    pub(super) async fn look_at_automations(self: &Arc<Self>) {
        if !self.automations_on() || self.automations.looking.swap(true, Ordering::SeqCst) {
            return;
        }
        let due = self.due_events(now_ms()).await;
        for d in due {
            self.run_automation(d).await;
        }
        self.automations.looking.store(false, Ordering::SeqCst);
    }

    /// The events not done with yet that start an enabled automation, the oldest first; the repositories' times of
    /// reading are kept, and the errors of reading told.
    async fn due_events(&self, now: i64) -> Vec<Due> {
        let (automations, read) = {
            let s = self.store();
            (
                s.automations
                    .iter()
                    .filter(|a| self.runs_now(a))
                    .cloned()
                    .collect::<Vec<_>>(),
                s.events.read.clone(),
            )
        };
        let mut found: Vec<(Automation, Event)> = Vec::new();
        for a in &automations {
            if let AutomationTrigger::Schedule { at, days } = &a.trigger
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
        let mut by_repo: BTreeMap<String, Vec<&Automation>> = BTreeMap::new();
        for a in &automations {
            if let Some(repo) = repo_of(&a.trigger) {
                by_repo.entry(repo.to_ascii_lowercase()).or_default().push(a);
            }
        }
        let mut errors: Vec<(String, Option<String>)> = Vec::new();
        let mut reads: Vec<(String, i64)> = Vec::new();
        for (repo, list) in by_repo {
            // From the last read (less what the search may list late), or from the first automation's start.
            let since = read
                .get(&repo)
                .copied()
                .unwrap_or_else(|| list.iter().map(|a| a.active_since.0).min().unwrap_or(now))
                - OVERLAP_MS;
            let has = |f: fn(&AutomationTrigger) -> bool| list.iter().any(|a| f(&a.trigger));
            let wants = github::Wants {
                updates: has(|t| matches!(t, AutomationTrigger::Review { .. } | AutomationTrigger::Comment { .. })),
                checks: has(|t| matches!(t, AutomationTrigger::Checks { .. })),
                requests: has(|t| matches!(t, AutomationTrigger::ReviewRequest { .. })),
            };
            let name = repo_of(&list[0].trigger).unwrap_or(&repo).to_string();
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
                        for a in list.iter().filter(|a| matches(&a.trigger, &e)) {
                            found.push(((*a).clone(), e.clone()));
                        }
                    }
                    reads.push((repo, r.until));
                    errors.extend(list.iter().map(|a| (a.id.clone(), None)));
                }
                Err(e) => {
                    log!("automations: cannot read {name} on GitHub: {e}");
                    let said = format!("GitHub を読めません：{}", e.chars().take(300).collect::<String>());
                    errors.extend(list.iter().map(|a| (a.id.clone(), Some(said.clone()))));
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
    async fn run_automation(self: &Arc<Self>, due: Due) {
        let now = now_ms();
        let (automation, started_today) = {
            let mut s = self.store();
            // Paused, changed or removed since the events were read: as it is now.
            let Some(a) = s
                .automations
                .iter()
                .find(|a| a.id == due.automation && self.runs_now(a) && due.event.at >= a.active_since.0)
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
            let started = s.started_since(schedule::midnight(now));
            (a, started)
        };
        let e = &due.event;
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
        };
        if started_today >= DAILY_LIMIT {
            run.skipped = Some(AutomationSkip::DailyLimit);
            run.error = Some(format!(
                "今日はもう {DAILY_LIMIT} 個のセッションを起動したので、見送りました。"
            ));
        } else {
            match self.automation_folder(&automation.folder, e) {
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
                            &cwd,
                            &name,
                            &fill(&automation.prompt, e),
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
            automation.name,
            e.key,
            match (&run.session_id, &run.error) {
                (Some(id), _) => format!("started session {id}"),
                (None, Some(why)) => format!("not started ({why})"),
                (None, None) => "not started".into(),
            }
        );
        {
            let mut s = self.store();
            s.add_run(run);
            s.save_runs();
            s.save_automations();
        }
        self.emit_automations();
    }

    /// The folder to start in: the automation's own, or the worktree that has the pull request's branch checked out
    /// among those of the registered repositories. Err: why there is none (no worktree is made for it).
    fn automation_folder(&self, folder: &AutomationFolder, e: &Event) -> Result<String, String> {
        let (repo, branch) = match folder {
            AutomationFolder::Path(p) => return Ok(p.clone()),
            AutomationFolder::Worktree | AutomationFolder::Unrecognized => {
                (e.repo.clone().unwrap_or_default(), e.branch.clone().unwrap_or_default())
            }
        };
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
    /// bring settings of its own), and sends the prompt. The session's id, and what went wrong with the prompt.
    async fn start_automation_session(
        self: &Arc<Self>,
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
        let mut launch = json!({ "op": "session.launch", "cwd": cwd, "name": name });
        if chrome {
            launch["chrome"] = json!(true);
        }
        let r = self.on_control(launch).await;
        let id = match r.get("sessionId").and_then(Value::as_str) {
            Some(id) if r.get("ok") == Some(&Value::Bool(true)) => id.to_string(),
            _ => {
                let said = r
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("起動できませんでした。");
                return Err(if r.get("needsTrust") == Some(&Value::Bool(true)) {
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
                InputFrom::Control,
            )
            .await;
        Ok((
            id,
            (!sent.ok).then(|| sent.error.unwrap_or_else(|| "文を送れませんでした。".into())),
        ))
    }

    // ---- the Gasho server ----

    /// Answers automation.set and automation.runs; gives back the rest.
    pub(super) fn on_automation_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let (request_id, r) = match m {
            HubToDaemon::AutomationSet {
                request_id,
                id,
                enabled,
            } => {
                let r = if self.automations_on() {
                    self.toggle_automation(&id, enabled)
                        .map_or_else(error, |_| result(true))
                } else {
                    error(NOT_ENABLED)
                };
                (request_id, r)
            }
            HubToDaemon::AutomationRuns { request_id, id, limit } => {
                let r = if self.automations_on() {
                    let limit = limit.map_or(RUNS_DEFAULT, |l| l.0.clamp(1, 500) as usize);
                    CommandResult {
                        automation_runs: Some(self.store().runs_of(id.as_deref(), limit)),
                        ..result(true)
                    }
                } else {
                    error(NOT_ENABLED)
                };
                (request_id, r)
            }
            m => return Some(m),
        };
        self.hub.send(DaemonToHub::CommandResult { request_id, result: r });
        None
    }

    /// Pauses or resumes the automation `id` (or of that name); resumed, it starts on the events from now on only.
    fn toggle_automation(&self, id: &str, enabled: bool) -> Result<Automation, String> {
        let a = {
            let mut s = self.store();
            let i = s.find(id).ok_or(NO_SUCH)?;
            let a = &mut s.automations[i];
            if a.enabled != enabled {
                a.enabled = enabled;
                if enabled {
                    a.active_since = Int(now_ms());
                }
                log!("automation {} {}", a.name, if enabled { "resumed" } else { "paused" });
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
                    "active": self.automations_on(),
                    "reviewRequestActive": self.review_requests_on(),
                    "dailyLimit": DAILY_LIMIT,
                    "startedToday": st.started_since(schedule::midnight(now)),
                }))
            }
            "automation.add" => self.add_automation(req.get("automation").unwrap_or(&Value::Null)).await,
            "automation.update" => {
                self.update_automation(&s("id"), req.get("automation").unwrap_or(&Value::Null))
                    .await
            }
            // Also while the Beta feature is not enabled: only the file changes then.
            "automation.set" => self
                .toggle_automation(&s("id"), req.get("enabled") == Some(&Value::Bool(true)))
                .map(|a| json!({ "automation": a })),
            "automation.remove" => {
                let removed = {
                    let mut st = self.store();
                    st.find(&s("id")).map(|i| {
                        let a = st.automations.remove(i);
                        st.save_automations();
                        a
                    })
                };
                match removed {
                    None => Err(NO_SUCH.to_string()),
                    Some(a) => {
                        log!("automation {} removed", a.name);
                        self.emit_automations();
                        Ok(json!({ "removed": a }))
                    }
                }
            }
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

    /// The definition's fields (name, trigger, folder, prompt, chrome), checked: a folder must be there.
    async fn definition_of(v: &Value) -> Result<Definition, String> {
        let name = v.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        let prompt = v.get("prompt").and_then(Value::as_str).unwrap_or_default().to_string();
        let trigger: AutomationTrigger = serde_json::from_value(v.get("trigger").cloned().unwrap_or_default())
            .map_err(|e| format!("出来事の指定が正しくありません：{e}"))?;
        let folder: AutomationFolder = serde_json::from_value(v.get("folder").cloned().unwrap_or_default())
            .map_err(|e| format!("フォルダーの指定が正しくありません：{e}"))?;
        if let Some(why) = check(&name, &trigger, &folder, &prompt) {
            return Err(why);
        }
        if let AutomationFolder::Path(p) = &folder
            && !tokio::fs::metadata(p).await.is_ok_and(|m| m.is_dir())
        {
            return Err(format!("フォルダーがありません：{p}"));
        }
        let chrome = match v.get("chrome") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(true),
            Some(_) => return Err("chrome は true か false です。".into()),
        };
        Ok(Definition {
            name,
            trigger,
            folder,
            prompt,
            chrome,
        })
    }

    async fn add_automation(&self, v: &Value) -> Result<Value, String> {
        let Definition {
            name,
            trigger,
            folder,
            prompt,
            chrome,
        } = Self::definition_of(v).await?;
        let now = now_ms();
        let a = Automation {
            id: random_hex(4),
            name,
            trigger,
            folder,
            prompt,
            chrome,
            enabled: v.get("enabled") != Some(&Value::Bool(false)),
            created_at: Int(now),
            active_since: Int(now),
            last_run_at: None,
            error: None,
        };
        {
            let mut s = self.store();
            if s.automations.iter().any(|x| x.name == a.name) {
                return Err(format!("同じ名前の自動処理があります：{}", a.name));
            }
            s.automations.push(a.clone());
            s.save_automations();
        }
        log!("automation {} added", a.name);
        self.emit_automations();
        Ok(json!({ "automation": a }))
    }

    /// Changes an automation's definition: it starts on the events from now on only, as a new one does.
    async fn update_automation(&self, id: &str, v: &Value) -> Result<Value, String> {
        let Definition {
            name,
            trigger,
            folder,
            prompt,
            chrome,
        } = Self::definition_of(v).await?;
        let a = {
            let mut s = self.store();
            let i = s.find(id).ok_or(NO_SUCH)?;
            if s.automations.iter().enumerate().any(|(j, x)| j != i && x.name == name) {
                return Err(format!("同じ名前の自動処理があります：{name}"));
            }
            let a = &mut s.automations[i];
            a.name = name;
            a.trigger = trigger;
            a.folder = folder;
            a.prompt = prompt;
            a.chrome = chrome;
            a.active_since = Int(now_ms());
            a.error = None;
            let a = a.clone();
            s.save_automations();
            a
        };
        log!("automation {} changed", a.name);
        self.emit_automations();
        Ok(json!({ "automation": a }))
    }
}

#[cfg(test)]
mod tests;
