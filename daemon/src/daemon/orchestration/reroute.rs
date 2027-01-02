// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A subtask whose session stops at a usage limit goes on in a new session, on the next model of its role
// (4rtofl/Gasho.Epic#1737): in the same worktree, with what the first one changed. The session that stopped stays, and
// orchestration_collect tells of the new one. What each session was given is kept in a file, so that it can be given
// again after gasho-daemon started again; what is being done about a session that stopped is not.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    AgentKind, OrchestrationModel, OrchestrationRerouted, SessionInfo, SessionSubtask, SessionSubtaskOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::Daemon;
use super::collect::State;
use super::model_of;
use crate::launch::Trust;
use crate::log;
use crate::orchestration::access::Access;
use crate::orchestration::limits::{Hit, called, claude_hit, reason_of};
use crate::orchestration::{Isolation, Task};
use crate::terminal::replace_private;
use crate::util::{aside, json_error, now_ms};

const FILE: &str = "subtasks.json";
/// How often, and how many times, the transcript of a Claude Code whose turn failed is read for why: it is written at
/// about the time the hook is run.
const LOOK_STEP: Duration = Duration::from_millis(300);
const LOOKS: usize = 10;
/// A subtask that stopped longer ago than this is not given to another model: gasho-daemon was not running then, and the
/// person or the session that gave it may have gone on without it.
const LATE_MS: i64 = 10 * 60_000;

/// What the session of a subtask was given.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Given {
    pub(super) task: Task,
    /// The session's name.
    pub(super) name: String,
    /// The folder it works in, and of a worktree of its own the branch and the commit it was made at.
    pub(super) cwd: String,
    pub(super) branch: Option<String>,
    pub(super) base: Option<String>,
    pub(super) on: OrchestrationModel,
    /// The models it was given to, or tried on, until now: each once.
    pub(super) tried: Vec<OrchestrationModel>,
    pub(super) rerouted: Vec<OrchestrationRerouted>,
    /// The sessions that had it before, and stopped.
    pub(super) before: Vec<String>,
    /// When the person last refused what the session asked for in its turn now (ms).
    pub(super) refused_at: Option<i64>,
    /// How the session's last turn ended, once that was looked for (mark.rs).
    pub(super) outcome: Option<SessionSubtaskOutcome>,
}

/// The session that has the subtask that `id` was given: `id` itself until another went on with it.
fn now_in<'a>(given: &'a HashMap<String, Given>, id: &'a str) -> &'a str {
    let after = given.iter().filter(|(_, g)| g.before.iter().any(|b| b == id));
    after.max_by_key(|(_, g)| g.before.len()).map_or(id, |(after, _)| after)
}

pub(crate) struct Reroutes {
    file: PathBuf,
    /// By the session's id.
    given: Mutex<HashMap<String, Given>>,
    /// The sessions that may have stopped at a usage limit: why another model did not go on with the subtask, or none
    /// while that is being seen to.
    stopped: Mutex<HashMap<String, Option<String>>>,
    /// How many turns of each session have started: a stop is that of the turn it was seen after, and is over once
    /// another one starts.
    turns: Mutex<HashMap<String, u64>>,
    /// The sessions of which how the last turn ended is being looked for (mark.rs).
    looking: Mutex<HashSet<String>>,
}

impl Reroutes {
    pub(crate) fn new(state_dir: &Path) -> Self {
        let file = state_dir.join(FILE);
        let given = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                log!(
                    "could not read {}; its subtasks stay on their models {}",
                    file.display(),
                    json_error(&e)
                );
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        Self {
            file,
            given: Mutex::new(given),
            stopped: Mutex::default(),
            turns: Mutex::default(),
            looking: Mutex::default(),
        }
    }

    fn change(&self, how: impl FnOnce(&mut HashMap<String, Given>)) {
        let mut given = self.given.lock().unwrap();
        how(&mut given);
        let text = serde_json::to_string(&*given).unwrap_or_default();
        if let Err(e) = replace_private(&self.file, &text) {
            log!("could not save {} {e}", self.file.display());
        }
    }

    /// The account `gone` of Claude Code is `into` now.
    pub(in crate::daemon) fn rename_account(&self, gone: &str, into: &str) {
        let of_it = |g: &Given| g.rerouted.iter().any(|r| r.limit.account.as_deref() == Some(gone));
        if !self.given.lock().unwrap().values().any(of_it) {
            return;
        }
        self.change(|all| {
            for r in all.values_mut().flat_map(|g| &mut g.rerouted) {
                super::handoff::rename_in(&mut r.limit, gone, into);
            }
        });
    }

    pub(super) fn forget(&self, id: &str) {
        self.change(|all| {
            all.remove(id);
        });
    }

    pub(super) fn given(&self, id: &str) -> Option<Given> {
        self.given.lock().unwrap().get(id).cloned()
    }

    /// As now_in.
    pub(super) fn now(&self, id: &str) -> String {
        now_in(&self.given.lock().unwrap(), id).to_string()
    }

    /// What the session `id` is as that of a subtask; none for any other.
    pub(super) fn mark(&self, id: &str) -> Option<SessionSubtask> {
        let given = self.given.lock().unwrap();
        let g = given.get(id)?;
        let replaced_by = Some(now_in(&given, id)).filter(|now| *now != id).map(String::from);
        Some(SessionSubtask {
            first_session_id: g.before.first().map_or(id, String::as_str).into(),
            outcome: g.outcome.filter(|_| replaced_by.is_none()),
            replaced_by,
        })
    }

    /// The turn of the session `id` that is its last now.
    pub(super) fn turn(&self, id: &str) -> u64 {
        self.turns.lock().unwrap().get(id).copied().unwrap_or_default()
    }

    /// Whether to see to the session `id`, which stopped after `turn`: it has not gone on since, and no one does yet, nor
    /// has.
    fn begin(&self, id: &str, turn: u64) -> bool {
        if self.now(id) != id {
            return false;
        }
        let mut stopped = self.stopped.lock().unwrap();
        let new = self.turn(id) == turn && !stopped.contains_key(id);
        if new {
            stopped.insert(id.into(), None);
        }
        new
    }

    /// The session `id`, which stopped after `turn`, was seen to: another went on with its subtask or it stopped at no
    /// usage limit, or it is left with `why`.
    fn seen_to(&self, id: &str, turn: u64, why: Option<String>) {
        let mut stopped = self.stopped.lock().unwrap();
        // Not once it has gone on by itself meanwhile: what is kept is of another stop then.
        if self.turn(id) != turn {
            return;
        }
        match why {
            None => {
                stopped.remove(id);
            }
            Some(why) => {
                stopped.insert(id.into(), Some(why));
            }
        }
    }

    fn keep_refusal(&self, id: &str, at: Option<i64>) {
        if self.given(id).is_some_and(|g| g.refused_at != at) {
            self.change(|all| {
                if let Some(g) = all.get_mut(id) {
                    g.refused_at = at;
                }
            });
        }
    }

    /// The person refused, at `at` (ms), what the session `id` asked for.
    pub(crate) fn refused(&self, id: &str, at: i64) {
        self.keep_refusal(id, Some(at));
    }

    pub(super) fn keep_outcome(&self, id: &str, outcome: Option<SessionSubtaskOutcome>) {
        let given = self.given.lock().unwrap().get(id).map(|g| g.outcome);
        if given.is_some_and(|o| o != outcome) {
            self.change(|all| {
                if let Some(g) = all.get_mut(id) {
                    g.outcome = outcome;
                }
            });
        }
    }

    /// How `turn` of the session `id` ended: kept, unless another one has started since. Whether it was.
    pub(super) fn ended(&self, id: &str, turn: u64, outcome: SessionSubtaskOutcome) -> bool {
        let turns = self.turns.lock().unwrap();
        let is_last = turns.get(id).copied().unwrap_or_default() == turn;
        if is_last {
            self.keep_outcome(id, Some(outcome));
        }
        is_last
    }

    /// Whether to look for how the last turn of the session `id` ended: no one does yet. Until `looked`.
    pub(super) fn look(&self, id: &str) -> bool {
        self.looking.lock().unwrap().insert(id.into())
    }

    pub(super) fn looked(&self, id: &str) {
        self.looking.lock().unwrap().remove(id);
    }

    /// A turn of the session `id` started.
    pub(crate) fn went_on(&self, id: &str) {
        self.keep_refusal(id, None);
        {
            let mut stopped = self.stopped.lock().unwrap();
            *self.turns.lock().unwrap().entry(id.into()).or_default() += 1;
            stopped.remove(id);
        }
        // Once the turn is counted: how the one before ended is not kept any more from then on (ended).
        self.keep_outcome(id, None);
    }

    pub(super) fn state(&self, id: &str) -> Option<State> {
        let stopped = self.stopped.lock().unwrap();
        Some(stopped.get(id)?.clone().map_or(State::Working, State::Failed))
    }
}

/// The models passed over until a subtask came to its own, for the session that gives it.
pub(super) fn passed(rerouted: &[OrchestrationRerouted]) -> Value {
    let one = |r: &OrchestrationRerouted| json!({ "from": r.from, "reason": reason_of(&r.limit) });
    rerouted.iter().map(one).collect()
}

impl Daemon {
    /// What the subtasks among the sessions were passed over for, as they are sent.
    pub(crate) fn with_rerouted(&self, sessions: &mut [SessionInfo]) {
        let given = self.reroutes.given.lock().unwrap();
        for i in sessions.iter_mut() {
            let rerouted = given.get(&i.session_id).map(|g| g.rerouted.clone());
            i.rerouted = rerouted.filter(|r| !r.is_empty());
        }
    }

    /// Whether Gasho has the session `id`, started by it.
    pub(super) fn is_known(&self, id: &str) -> bool {
        self.managed().has(id) || self.codex.has(id) || self.acp_has(id)
    }

    /// The session that went on with the subtask of `id`, or with its work, if one did.
    pub(crate) fn handed_to(&self, id: &str) -> Option<String> {
        let rerouted = Some(self.reroutes.now(id)).filter(|now| now != id);
        rerouted
            .or_else(|| self.handoffs.next(id))
            .filter(|now| self.is_known(now))
    }

    /// Keeps what the session `id` was given, and no longer what sessions that are gone were.
    pub(super) fn keep_given(&self, id: &str, given: Given) {
        let ids: Vec<String> = self.reroutes.given.lock().unwrap().keys().cloned().collect();
        let gone: Vec<String> = ids.into_iter().filter(|id| !self.is_known(id)).collect();
        self.reroutes.change(|all| {
            all.retain(|id, _| !gone.contains(id));
            all.insert(id.into(), given);
        });
    }

    /// The usage limit that the last turn of the session `id` stopped at, as far as its agent told it. `ended`: it ended
    /// just now, and what tells it may not be written yet.
    pub(super) async fn limit_hit(self: &Arc<Self>, id: &str, ended: bool) -> Option<Hit> {
        if self.codex.has(id) {
            return self.codex.stopped_at_limit(id).then(Hit::default);
        }
        if let Some(acp) = self.acp_of(id) {
            return acp.stopped_at_limit(id);
        }
        let looks = if ended { LOOKS } else { 1 };
        for _ in 0..looks {
            if let Some(error) = self.claude_error(id).await {
                return claude_hit(&error);
            }
            if ended {
                tokio::time::sleep(LOOK_STEP).await;
            }
        }
        None
    }

    /// A turn of the session `id` ended, maybe at a usage limit. Only what another session gave is given on.
    pub(crate) fn subtask_stopped(self: &Arc<Self>, id: &str) {
        let turn = self.reroutes.turn(id);
        let (d, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            if d.subtask_of(&id).is_some() && d.reroutes.begin(&id, turn) {
                let hit = d.limit_hit(&id, true).await;
                d.see_to(&id, turn, hit).await;
            }
        });
    }

    /// How the subtask of the session `id`, whose turn ended, goes: as far as a usage limit has to do with it.
    pub(super) async fn after_limit(self: &Arc<Self>, id: &str) -> Option<State> {
        if let Some(s) = self.reroutes.state(id) {
            return Some(s);
        }
        let turn = self.reroutes.turn(id);
        let hit = self.limit_hit(id, false).await?;
        if self.reroutes.begin(id, turn) {
            let (d, id) = (self.clone(), id.to_string());
            tokio::spawn(async move { d.see_to(&id, turn, Some(hit)).await });
        }
        Some(State::Working)
    }

    /// Whether the session `id` still is as it stopped after `turn`: no other turn started, nor will one with an input
    /// that waits for it.
    fn is_as_it_stopped(&self, id: &str, turn: u64) -> bool {
        let info = self.plugin_sessions().into_iter().find(|s| s.session_id == id);
        self.reroutes.turn(id) == turn && info.is_some_and(|i| i.pending_inputs.is_none_or(|n| n.0 == 0))
    }

    async fn see_to(self: &Arc<Self>, id: &str, turn: u64, hit: Option<Hit>) {
        let why = match hit {
            None => None,
            Some(hit) => match self.give_on(id, turn, hit).await {
                Err(_) if !self.is_as_it_stopped(id, turn) => {
                    log!("the subtask {id} went on by itself after a usage limit: no other session goes on with it");
                    None
                }
                r => r.err(),
            },
        };
        if let Some(why) = &why {
            log!(
                "the subtask {id} stopped at a usage limit, and stays: {why}",
                why = aside(why)
            );
        }
        self.reroutes.seen_to(id, turn, why);
    }

    /// Gives the subtask of the session `id`, which stopped at a usage limit after `turn`, to the next model of its role.
    /// Else why not, in words for the session that gave it. Not once it has gone on by itself: both would change the same
    /// worktree.
    async fn give_on(self: &Arc<Self>, id: &str, turn: u64, hit: Hit) -> Result<(), String> {
        const GONE: &str = "このサブタスクのセッションがなくなりました。";
        let still = || {
            let still = self.is_as_it_stopped(id, turn);
            still
                .then_some(())
                .ok_or_else(|| "元のセッションが作業を続けています。".to_string())
        };
        let info = self.plugin_sessions().into_iter().find(|s| s.session_id == id);
        let info = info.ok_or(GONE)?;
        let kept = self.subtask_of(id).ok_or(GONE)?;
        let at = info.last_activity_at.map_or_else(now_ms, |t| t.0);
        let given = self.reroutes.given(id);
        let on = given.as_ref().map(|g| g.on.clone()).unwrap_or(OrchestrationModel {
            agent: info.agent.unwrap_or(AgentKind::Claude),
            account: None,
            model: info.model.clone().unwrap_or_default(),
        });
        let offer = self.offer_for(&on);
        let limit = self.limit_reached(&offer, info.account.as_deref(), hit, at).await;
        let why = reason_of(&limit);
        let Some(given) = given.filter(|g| g.task.by_role().is_some()) else {
            return Err(format!(
                "{why}。モデルを指定して任せた作業なので、ほかのモデルには替えていません。"
            ));
        };
        if now_ms() - at > LATE_MS {
            return Err(format!(
                "{why}。止まってから時間がたっているので、ほかのモデルには替えていません。"
            ));
        }
        let by = info.launched_by.map(|p| p.session_id).unwrap_or_default();
        let mut giver = self.giver(&by).await.map_err(|e| format!("{why}。{e}"))?;
        // The session that gave it may have been let go further since.
        giver.access = giver.access.min(kept.access);
        if given.task.isolation == Isolation::Worktree && giver.access == Access::Read {
            return Err(format!(
                "{why}。任せたセッションが、ファイルを変えない設定になっているので、ほかのモデルには替えていません。"
            ));
        }
        giver.elsewhere = given.task.folder.is_some();
        if giver.elsewhere {
            let in_repo = !giver.leaves_its_folder(false)
                && giver.leaves_its_folder(true)
                && super::delegate::in_git_worktree(Path::new(&given.cwd)).await;
            if !giver.leaves_its_folder(in_repo) {
                return Err(format!(
                    "{why}。任せたセッションが、フォルダーの外を利用者の確認なしには触れない設定になっているので、ほかのモデルには替えていません。"
                ));
            }
        }
        let mut tried = given.tried.clone();
        let mut unstarted = String::new();
        loop {
            let cwd = Path::new(&given.cwd);
            let p = self.pick_now(&giver, &given.task, cwd, &mut tried).await;
            let p = p.map_err(|e| format!("{why}。ほかのモデルにも替えられませんでした。{e}{unstarted}"))?;
            still()?;
            let on = model_of(&p.offer);
            tried.push(on.clone());
            let mut rerouted = given.rerouted.clone();
            rerouted.push(OrchestrationRerouted {
                from: given.on.clone(),
                limit: limit.clone(),
            });
            for r in &p.rerouted {
                if !rerouted.iter().any(|o| o.from == r.from) {
                    rerouted.push(r.clone());
                }
            }
            let mut before = given.before.clone();
            before.push(id.into());
            let next = Given {
                on: on.clone(),
                tried: tried.clone(),
                rerouted,
                before,
                outcome: None,
                ..given.clone()
            };
            match self.start_subtask_in(&giver, next, &p, Trust::No, &still).await {
                Ok((new, _)) => {
                    // The work of the session that gave it was handed on meanwhile.
                    let by = self.plugin_sessions().into_iter().find(|s| s.session_id == id);
                    let by = by.and_then(|s| s.launched_by).map(|p| p.session_id);
                    if let Some(by) = by.filter(|by| *by != giver.at.session_id) {
                        self.give_to(std::slice::from_ref(&new), &by).await;
                    }
                    log!(
                        "the subtask {id} stopped at a usage limit; {new} goes on with it ({})",
                        called(&on)
                    );
                    self.emit_sessions();
                    return Ok(());
                }
                Err(e) => {
                    let e = e.why();
                    log!(
                        "the subtask {id} could not go on with {}: {e}",
                        called(&on),
                        e = aside(&e)
                    );
                    unstarted += &format!(" {} は起動できませんでした：{e}", called(&on));
                }
            }
        }
    }
}
