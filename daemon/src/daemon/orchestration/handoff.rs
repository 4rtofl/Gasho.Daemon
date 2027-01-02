// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A session with the orchestration tools that is near a usage limit, or stopped at one (4rtofl/Gasho.Daemon#512): the
// person is asked whether another model is to go on with its work (SessionInfo.handoff), and only their answer
// (session.handoff) starts a new session. What is asked, what was answered and what the work was for are kept in a file.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gasho_protocol::{
    AgentKind, CommandResult, OrchestrationLimit, OrchestrationLimitKind, OrchestrationModel, SessionHandoff,
    SessionInfo,
};
use serde::{Deserialize, Serialize};

use super::super::Daemon;
use super::collect::{MAX_ERROR, State, state_of};
use super::delegate::Giver;
use super::limits::{Plan, UNTOLD_MS};
use super::{Offer, candidates, model_of};
use crate::accounts::Agent;
use crate::launch::{InputFrom, Switches, error, result};
use crate::log;
use crate::managed::{handoff_name, random_hex};
use crate::mcp::StartOptions;
use crate::orchestration::Isolation;
use crate::orchestration::access::Subtask;
use crate::orchestration::handoff::{Given, Story};
use crate::orchestration::limits::called;
use crate::orchestration::profiles::Guide;
use crate::terminal::replace_private;
use crate::util::{aside, clip, json_error, now_ms};

const FILE: &str = "handoffs.json";
/// The roles whose candidates can take the work on, after the model that the person starts such sessions with.
const ROLES: [&str; 2] = ["設計", "実装"];
/// How much of what was said last is read, in messages.
const SAID: usize = 12;

/// What the person is asked, or was.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Asked {
    handoff: SessionHandoff,
    /// Until when (ms): its limit is reset then.
    until: i64,
}

impl Asked {
    fn is_of(&self, limit: &OrchestrationLimit) -> bool {
        let own = &self.handoff.limit;
        (own.agent, &own.account, &own.window) == (limit.agent, &limit.account, &limit.window)
    }
}

/// Has a limit of Claude Code's account `gone` be that of `into`; whether it was one.
pub(super) fn rename_in(limit: &mut OrchestrationLimit, gone: &str, into: &str) -> bool {
    let its = limit.agent == AgentKind::Claude && limit.account.as_deref() == Some(gone);
    if its {
        limit.account = Some(into.into());
    }
    its
}

/// By the session's id.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Kept {
    asked: HashMap<String, Asked>,
    answered: HashMap<String, Vec<Asked>>,
    /// What the work was for, of the sessions that went on with another's: their first message is Gasho's.
    goals: HashMap<String, String>,
    /// The session that went on with the work of each.
    next: HashMap<String, String>,
}

impl Kept {
    /// Whether the person answered for the session `id` under `limit` already: they are asked once for each window until
    /// it is reset, and once more when a session that was near it stops at it.
    fn is_answered(&self, id: &str, limit: &OrchestrationLimit, now: i64) -> bool {
        self.answered.get(id).into_iter().flatten().any(|a| {
            let reached = a.handoff.limit.kind == OrchestrationLimitKind::Reached;
            a.until > now && a.is_of(limit) && (reached || limit.kind == OrchestrationLimitKind::Near)
        })
    }

    /// What is asked of the session `id` is answered.
    fn answer(&mut self, id: &str, now: i64) {
        if let Some(a) = self.asked.remove(id) {
            let all = self.answered.entry(id.into()).or_default();
            all.retain(|a| a.until > now);
            all.push(a);
        }
    }
}

pub(crate) struct Handoffs {
    file: PathBuf,
    kept: Mutex<Kept>,
    /// The sessions whose answer is being seen to.
    going: Mutex<HashSet<String>>,
    /// The session whose work each new one is being sent, by the new one's id.
    sending: Mutex<HashMap<String, String>>,
}

impl Handoffs {
    pub(crate) fn new(state_dir: &Path) -> Self {
        let file = state_dir.join(FILE);
        let kept = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                log!(
                    "could not read {}; it is asked again {}",
                    file.display(),
                    json_error(&e)
                );
                Kept::default()
            }),
            Err(_) => Kept::default(),
        };
        Self {
            file,
            kept: Mutex::new(kept),
            going: Mutex::default(),
            sending: Mutex::default(),
        }
    }

    /// `how` tells whether it changed anything.
    fn change(&self, how: impl FnOnce(&mut Kept) -> bool) -> bool {
        let mut kept = self.kept.lock().unwrap();
        let changed = how(&mut kept);
        if changed {
            let text = serde_json::to_string(&*kept).unwrap_or_default();
            if let Err(e) = replace_private(&self.file, &text) {
                log!("could not save {} {e}", self.file.display());
            }
        }
        changed
    }

    /// The account `gone` of Claude Code is `into` now: what was asked and answered of its limits holds for that one.
    pub(in crate::daemon) fn rename_account(&self, gone: &str, into: &str) {
        self.change(|k| {
            let mut changed = false;
            for a in k.asked.values_mut().chain(k.answered.values_mut().flatten()) {
                changed |= rename_in(&mut a.handoff.limit, gone, into);
            }
            changed
        });
    }

    /// The session that went on with the work of `id`, if one did.
    pub(super) fn next(&self, id: &str) -> Option<String> {
        self.kept.lock().unwrap().next.get(id).cloned()
    }

    /// The session whose work the session `id` is being sent, if it is: its subtasks are both's until that is done.
    pub(super) fn sending(&self, id: &str) -> Option<String> {
        self.sending.lock().unwrap().get(id).cloned()
    }

    fn asked(&self, id: &str, now: i64) -> Option<SessionHandoff> {
        let kept = self.kept.lock().unwrap();
        let asked = kept.asked.get(id).filter(|a| a.until > now)?;
        Some(asked.handoff.clone())
    }

    /// Asks the person about the session `id` under a limit, with the models that can go on, unless they answered that;
    /// none: it is under none. Whether that is another thing than before.
    fn ask(&self, id: &str, about: Option<(OrchestrationLimit, Vec<OrchestrationModel>)>, now: i64) -> bool {
        self.change(|k| {
            let before = k.asked.remove(id);
            let same = |b: &&Asked, limit: &OrchestrationLimit| {
                b.until > now && b.is_of(limit) && b.handoff.limit.kind == limit.kind
            };
            let after = about
                .filter(|(limit, _)| !k.is_answered(id, limit, now))
                .map(|(limit, candidates)| Asked {
                    until: limit.resets_at.map_or(now + UNTOLD_MS, |t| t.0),
                    handoff: SessionHandoff {
                        id: before
                            .as_ref()
                            .filter(|b| same(b, &limit))
                            .map_or_else(|| format!("handoff-{}", random_hex(8)), |b| b.handoff.id.clone()),
                        limit,
                        candidates,
                    },
                });
            let changed = before.map(|b| b.handoff) != after.as_ref().map(|a| a.handoff.clone());
            if let Some(a) = after {
                k.asked.insert(id.into(), a);
            }
            changed
        })
    }
}

impl Daemon {
    /// What the person is asked about the sessions, as they are sent.
    pub(crate) fn with_handoff(&self, sessions: &mut [SessionInfo]) {
        let now = now_ms();
        for i in sessions.iter_mut() {
            i.handoff = self.handoffs.asked(&i.session_id, now);
        }
    }

    /// A turn of the session `id` ended: `failed`, maybe at a usage limit. The person is asked about one with the
    /// orchestration tools once it is under a limit, and no longer once it is not.
    pub(crate) fn commander_ended(self: &Arc<Self>, id: &str, failed: bool) {
        if !self.orchestrates(id) {
            return;
        }
        let (d, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let about = d.handoff_now(&id, failed).await;
            d.forget_handoffs();
            if d.handoffs.ask(&id, about, now_ms()) {
                d.emit_sessions();
            }
        });
    }

    /// Lets go of what is kept of the sessions that are gone.
    fn forget_handoffs(&self) {
        let ids: HashSet<String> = {
            let k = self.handoffs.kept.lock().unwrap();
            let ids = k.asked.keys().chain(k.answered.keys()).chain(k.goals.keys());
            ids.chain(k.next.keys()).cloned().collect()
        };
        let gone: Vec<String> = ids.into_iter().filter(|id| !self.is_known(id)).collect();
        if !gone.is_empty() {
            self.handoffs.change(|k| {
                k.asked.retain(|id, _| !gone.contains(id));
                k.answered.retain(|id, _| !gone.contains(id));
                k.goals.retain(|id, _| !gone.contains(id));
                k.next.retain(|id, _| !gone.contains(id));
                true
            });
        }
    }

    pub(in crate::daemon) fn info_of(&self, id: &str) -> Option<SessionInfo> {
        self.plugin_sessions().into_iter().find(|s| s.session_id == id)
    }

    /// The model that the session of `info` runs on, and the plan it is of; none for an API connection, which has none.
    fn on_plan(&self, info: &SessionInfo) -> Option<(Offer, Plan)> {
        let kind = info.agent.unwrap_or(AgentKind::Claude);
        let agent = Agent::of(kind)?;
        let account = info.account.clone().unwrap_or_else(|| self.accounts.default_id(agent));
        if agent == Agent::Claude && self.accounts.is_api(&account) {
            return None;
        }
        let on = self.offer_for(&OrchestrationModel {
            agent: kind,
            account: None,
            model: info.model.clone().unwrap_or_default(),
        });
        Some((on, (agent, account)))
    }

    /// The limit that the session `id` is under now that its turn ended, and the models that can go on with its work.
    async fn handoff_now(
        self: &Arc<Self>,
        id: &str,
        failed: bool,
    ) -> Option<(OrchestrationLimit, Vec<OrchestrationModel>)> {
        let hit = if failed { self.limit_hit(id, true).await } else { None };
        let (on, plan) = self.on_plan(&self.info_of(id)?)?;
        let limit = match hit {
            Some(hit) => self.limit_reached(&on, Some(&plan.1), hit, now_ms()).await,
            None => {
                self.read_plans(self.limits.due(vec![plan.clone()], now_ms())).await;
                let from = self.guide().limits.commander.0;
                self.limits.on(&plan, &on.model, &on.name, from, now_ms())?
            }
        };
        if self.handoffs.kept.lock().unwrap().is_answered(id, &limit, now_ms()) {
            return None;
        }
        let giver = self.giver(id).await.ok()?;
        let next = self.successors(&giver, &on, &plan).await;
        Some((limit, next.iter().map(model_of).collect()))
    }

    /// The model that the person starts the sessions with the orchestration tools with, among those `offered`. None when
    /// it is not there, or they chose an account that is not on this machine: the settings are the same for every
    /// working server, and the usual account is not the one they chose.
    fn started_with<'a>(&self, guide: &Guide, offered: &'a [Offer]) -> Option<&'a Offer> {
        let c = &guide.commander;
        if let (Some(account), Some(agent)) = (&c.account, Agent::of(c.agent))
            && !self.accounts.has(agent, account)
            && !(agent == Agent::Claude && self.accounts.has(agent, &self.accounts.kept(account)))
        {
            return None;
        }
        let api = c.account.as_ref().filter(|a| self.accounts.is_api(a));
        let of_it = || {
            offered
                .iter()
                .filter(|o| o.agent == c.agent && o.account.as_ref() == api)
        };
        if c.model.is_some() {
            return of_it().find(|o| c.model.as_ref() == Some(&o.model));
        }
        let default = self.default_model(c.agent);
        of_it()
            .find(|o| default.as_ref() == Some(&o.model))
            .or_else(|| of_it().next())
    }

    /// The models that can go on with the work of `before`, which runs on `on` of `plan`, the best first: those that
    /// are offered, spared by no usage limit, and would go no further than it without asking the person.
    async fn successors(self: &Arc<Self>, before: &Giver, on: &Offer, plan: &Plan) -> Vec<Offer> {
        self.read_unknown_models().await;
        let (guide, offered) = (self.guide(), self.offered());
        let of_roles = ROLES.iter().filter_map(|name| guide.role(name));
        let of_roles = of_roles.flat_map(|r| candidates(r, &offered, &|_: &Offer| None));
        let mut all: Vec<&Offer> = Vec::new();
        for o in self
            .started_with(&guide, &offered)
            .into_iter()
            .chain(of_roles.map(|(o, _)| o))
        {
            // Qwen Code is given no tool that gasho-daemon answers.
            let same = o == on && self.plan_of(o).as_ref() == Some(plan);
            if o.agent != AgentKind::Qwen && !same && !all.contains(&o) {
                all.push(o);
            }
        }
        let plans = all.iter().filter_map(|o| self.plan_of(o)).collect();
        self.read_plans(self.limits.due(plans, now_ms())).await;
        let mut next = Vec::new();
        for o in all {
            let further = before.keeps(Isolation::Worktree, o.agent, None).confined()
                && self.goes_further(o.agent, Path::new(&before.at.cwd)).await.is_some();
            if !further && self.limit_on(o, guide.limits.commander.0).is_none() {
                next.push(o.clone());
            }
        }
        next
    }

    /// session.handoff: the person's answer to what they are asked about the session `id`.
    pub(crate) async fn answer_handoff(
        self: &Arc<Self>,
        id: &str,
        asked: &str,
        to: Option<OrchestrationModel>,
    ) -> CommandResult {
        if !self.handoffs.going.lock().unwrap().insert(id.into()) {
            return error("このセッションは、いま引き継いでいます。");
        }
        let r = match self.handoffs.asked(id, now_ms()).filter(|h| h.id == asked) {
            None => Err("この引き継ぎの確認は、もう終わっています。".into()),
            Some(h) => match to {
                None => {
                    self.handoffs.change(|k| {
                        k.answer(id, now_ms());
                        true
                    });
                    self.emit_sessions();
                    Ok(result(true))
                }
                Some(to) => self.hand_on(id, h, &to).await,
            },
        };
        self.handoffs.going.lock().unwrap().remove(id);
        r.unwrap_or_else(|e| {
            log!("the work of {id} was not handed on: {e}", e = aside(&e));
            error(e)
        })
    }

    /// Hands the work of the session `id` on to a new one on `to`. Nothing of `id` changes before the new one has
    /// started, which has its first message only once `id` has stopped: both would work in the same folder.
    async fn hand_on(
        self: &Arc<Self>,
        id: &str,
        asked: SessionHandoff,
        to: &OrchestrationModel,
    ) -> Result<CommandResult, String> {
        const GONE: &str = "引き継ぐセッションが見つかりません。";
        let info = self.info_of(id).ok_or(GONE)?;
        let (on, plan) = self.on_plan(&info).ok_or(GONE)?;
        let before = self.giver(id).await?;
        let next = self.successors(&before, &on, &plan).await;
        let Some(offer) = next.iter().find(|o| model_of(o) == *to) else {
            // What is shown was so when it was asked.
            let now = next.iter().map(model_of).collect();
            if self.handoffs.ask(id, Some((asked.limit, now)), now_ms()) {
                self.emit_sessions();
            }
            return Err(format!(
                "{} には、いまは引き継げません。利用枠が残りわずかになったか、使えなくなっています。ほかの候補を選んでください。",
                called(to)
            ));
        };
        let folder = || {
            Path::new(&info.cwd)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        };
        let name = info.name.clone().filter(|n| !n.is_empty()).or_else(folder);
        let name = name.unwrap_or_default();
        let kept = self.handoffs.kept.lock().unwrap().goals.get(id).cloned();
        let goal = match kept {
            Some(g) => Some(g),
            None => self.said_first(id).await,
        };
        let story = Story {
            name: name.clone(),
            limit: asked.limit,
            goal: goal.clone(),
            steps: self.steps_in(id).await,
            subtasks: self.told_subtasks(&before.at.session_id).await,
            said: self.said_in(id, SAID).await.unwrap_or_else(|e| {
                log!(
                    "the work of {id} is handed on without what was said last: {e}",
                    e = aside(&e)
                );
                Vec::new()
            }),
        };
        let started = self
            .launch_with_profile(
                &before.at.cwd,
                Some(&handoff_name(&name)),
                // Claude Code trusts the folder of a session of its own already.
                (before.agent == AgentKind::Claude).into(),
                Some(offer.agent),
                false,
                None,
                // An API connection runs its own.
                offer.account.is_none().then_some(offer.model.as_str()),
                None,
                None,
                offer.account.as_deref(),
                StartOptions {
                    orchestration: true,
                    subtask: Some(Subtask {
                        commander: true,
                        ..before.keeps(Isolation::Worktree, offer.agent, None)
                    }),
                    ..self.start_options_of(id)
                },
                None,
            )
            .await;
        let Some(new) = started.session_id.filter(|_| started.ok) else {
            return Err(started.error.unwrap_or_else(|| "起動できませんでした。".into()));
        };
        let left = match self.stop_handed_on(id).await {
            Ok(left) => left,
            Err(why) => {
                self.remove(&new).await;
                return Err(format!(
                    "前のセッションを止められなかったので、引き継いでいません。{why}"
                ));
            }
        };
        // It may ask for the subtasks before it is known that it was sent this. Their records change only once it was, as
        // some start, end and go on in other sessions meanwhile: changed before, not all would be found to change back.
        let from = before.at.session_id.clone();
        self.handoffs.sending.lock().unwrap().insert(new.clone(), from.clone());
        let sent = self
            .input_from(
                &format!("handoff-{}", random_hex(8)),
                &new,
                &story.told(),
                Switches::default(),
                Vec::new(),
                InputFrom::Automation,
            )
            .await;
        if sent.ok {
            self.give_all_to(&from, &new).await;
        }
        self.handoffs.sending.lock().unwrap().remove(&new);
        if !sent.ok {
            self.remove(&new).await;
            return Err(format!(
                "引き継ぎの文を送れなかったので、引き継いでいません。前のセッションの作業は止めてあります：{}",
                sent.error.unwrap_or_default()
            ));
        }
        self.handoffs.change(|k| {
            k.answer(id, now_ms());
            if let Some(g) = goal {
                k.goals.insert(new.clone(), g);
            }
            k.next.insert(id.into(), new.clone());
            true
        });
        log!("{new} goes on with the work of {id} ({})", called(to));
        self.emit_sessions();
        let warnings: Vec<String> = started.warning.into_iter().chain(left).collect();
        Ok(CommandResult {
            session_id: Some(new),
            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
            ..result(true)
        })
    }

    /// The subtasks that the session `me` gave, as the one that goes on with its work is told of them.
    async fn told_subtasks(self: &Arc<Self>, me: &str) -> Vec<Given> {
        const CUT: &str = "途中で中断している（作業は終わっていない）。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください";
        const REFUSED: &str = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まっている（作業は終わっていない）。やり直す前に、利用者に確かめてください";
        let mut all = Vec::new();
        for (i, _) in self.subtasks_of(me) {
            let given = self.reroutes.given(&i.session_id);
            let state = match state_of(&i).or_else(|| self.reroutes.state(&i.session_id)) {
                Some(State::Working) => "作業中".into(),
                Some(State::Waiting(for_what)) => format!("利用者の答えを待っている（{for_what}）"),
                Some(State::Failed(why)) => format!("止まっている（{why}）"),
                None if self.was_refused(&i.session_id).await => REFUSED.into(),
                None if self.was_turn_cut(&i.session_id).await => CUT.into(),
                Some(State::Done(_) | State::Cut(..)) | None => match self.turn_error(&i.session_id).await {
                    Some(error) => {
                        let error = clip(&error, MAX_ERROR);
                        format!("エラーで止まっている（作業は終わっていない。エラー：{error}）")
                    }
                    None => "返答を終えている".into(),
                },
            };
            let on = given.as_ref().map(|g| g.on.clone()).unwrap_or(OrchestrationModel {
                agent: i.agent.unwrap_or(AgentKind::Claude),
                account: None,
                model: i.model.clone().unwrap_or_default(),
            });
            all.push(Given {
                id: i.session_id,
                name: i.name.unwrap_or_default(),
                on: called(&on),
                state,
                branch: given.and_then(|g| g.branch),
            });
        }
        all
    }

    /// Makes `to` the session that gave all the subtasks of `from`, those still being started too.
    async fn give_all_to(&self, from: &str, to: &str) {
        self.subtasks.hand_on(from, to);
        self.hand_on_trusts(from, to);
        // Again for one that started meanwhile. One that starts later is given to it by what starts it.
        for _ in 0..2 {
            let ids: Vec<String> = self.given_by(from).into_iter().map(|(i, _)| i.session_id).collect();
            if !ids.is_empty() {
                self.give_to(&ids, to).await;
            }
        }
    }

    /// Makes `to` the session that gave the subtasks `ids` (SessionInfo.launchedBy), and keeps that.
    pub(super) async fn give_to(&self, ids: &[String], to: &str) {
        let Some(parent) = self.parent_at(to) else {
            return;
        };
        let managed = {
            let mut mg = self.managed();
            let mut any = false;
            for id in ids {
                if let Some(m) = mg.get_mut(id) {
                    m.launched_by = Some(parent.clone());
                    any = true;
                }
            }
            any
        };
        if managed {
            self.save_managed().await;
        }
        self.codex.set_parent(ids, &parent).await;
        for acp in self.acp_all() {
            acp.set_parent(ids, &parent).await;
        }
    }
}

#[cfg(test)]
mod tests;
