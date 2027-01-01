// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon does with the orchestration tools of a session (orchestration.rs; 4rtofl/Gasho.Epic#1735).
// `gasho-daemon mcp` passes each call over the control socket (op orchestration.call), naming its session by the key it
// was started with (screen.rs keeps the keys). Any program of the person's can call the socket, and a session's agent can
// read its own key: so what a call may do is decided here, by the session the key names, and never by what the call says.
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use gasho_protocol::{
    AgentKind, AgentStatus, OrchestrationCandidate, OrchestrationEffort, OrchestrationLimit, OrchestrationModel,
    OrchestrationSettings,
};
use serde_json::{Value, json};

use super::Daemon;
use crate::accounts::Agent;
use crate::antigravity::AgySessions;
use crate::launch::CHAT_NO_ORCHESTRATION;
use crate::log;
use crate::managed::ManagedSession;
use crate::model_catalog::default_effort;
use crate::orchestration::limits::reason_of;
use crate::orchestration::profiles::{Guide, Role};
use crate::orchestration::{self as tools, EFFORTS, MAX_TASKS};
use crate::senju::tools::text_answer;
use crate::util::{aside, shown};

mod collect;
pub(super) mod delegate;
pub(super) mod handoff;
pub(super) mod limits;
mod mark;
pub(super) mod reroute;

/// How long a call waits for the agents to say which models they offer: a part of what the shortest call may take
/// (SHORT_WAIT_SECONDS).
const MODELS_WAIT: Duration = Duration::from_secs(30);

/// A model a subtask can be started on now.
#[derive(Clone, Debug, PartialEq)]
struct Offer {
    agent: AgentKind,
    model: String,
    name: String,
    /// Lowest first; none for a model without effort levels.
    efforts: Vec<String>,
    /// What to ask for when no level is: Claude Code would take the one the person saved for their own sessions. None
    /// for one not known, and for the other agents, whose subtasks start at their models' own (codex_sessions.rs,
    /// antigravity.rs).
    default_effort: Option<String>,
    /// An API connection of Claude Code's: the account that runs it, and no other model.
    account: Option<String>,
}

impl Offer {
    fn is(&self, c: &OrchestrationCandidate) -> bool {
        self.agent == c.agent && self.account == c.account && self.model == c.model
    }
}

/// `o`, as the settings and the screens name it.
fn model_of(o: &Offer) -> OrchestrationModel {
    OrchestrationModel {
        agent: o.agent,
        account: o.account.clone(),
        model: o.model.clone(),
    }
}

/// The models to give work of `role` to among those `offered`, the best first, each with the usage limit that keeps it
/// from being used now, if one does (`limit_on`).
fn candidates<'a>(
    role: &Role,
    offered: &'a [Offer],
    limit_on: &dyn Fn(&Offer) -> Option<OrchestrationLimit>,
) -> Vec<(&'a Offer, Option<OrchestrationLimit>)> {
    role.candidates
        .iter()
        .filter_map(|c| offered.iter().find(|o| o.is(c)))
        .map(|o| (o, limit_on(o)))
        .collect()
}

/// The effort level that `role` has for `offer` alone, if any: it goes before the role's.
fn own_effort(role: &Role, offer: &Offer) -> Option<OrchestrationEffort> {
    role.candidates.iter().find(|c| offer.is(c))?.effort
}

/// The arguments of a call, as its tool takes them.
fn arguments<T: serde::de::DeserializeOwned>(req: &Value) -> Result<T, String> {
    let given = req.get("arguments").cloned().unwrap_or(json!({}));
    serde_json::from_value(given).map_err(|e| format!("引数を読めませんでした：{e}"))
}

/// orchestration_roster's answer.
fn roster(guide: &Guide, offered: &[Offer], limit_on: &dyn Fn(&Offer) -> Option<OrchestrationLimit>) -> Value {
    let named = |o: &Offer| {
        let mut m = json!({ "agent": o.agent, "model": o.model });
        if let Some(a) = &o.account {
            m["account"] = json!(a);
        }
        m
    };
    let roles: Vec<_> = guide
        .roles
        .iter()
        .map(|r| (r, candidates(r, offered, limit_on)))
        .collect();
    let models: Vec<Value> = offered
        .iter()
        .map(|o| {
            let mut m = named(o);
            m["name"] = json!(o.name);
            m["efforts"] = json!(o.efforts);
            if let Some(p) = guide.profile(o.agent, o.account.as_deref(), &o.model) {
                m["tags"] = json!(p.tags);
                m["note"] = json!(p.note);
            }
            let good_at: Vec<&str> = roles
                .iter()
                .filter(|(_, c)| c.iter().any(|(c, _)| *c == o))
                .map(|(r, _)| r.name.as_str())
                .collect();
            m["roles"] = json!(good_at);
            m
        })
        .collect();
    let roles: Vec<Value> = roles
        .into_iter()
        .map(|(r, offers)| {
            let candidate = |(o, limit): (&Offer, Option<OrchestrationLimit>)| {
                let mut c = named(o);
                if let Some(e) = own_effort(r, o) {
                    c["effort"] = json!(e);
                }
                if let Some(l) = limit {
                    c["limit"] = json!(reason_of(&l));
                }
                c
            };
            let candidates: Vec<Value> = offers.into_iter().map(candidate).collect();
            let mut role = json!({ "role": r.name, "effort": r.effort, "candidates": candidates });
            if let Some(levels) = &r.recommended {
                role["recommended"] = json!(levels);
            }
            role
        })
        .collect();
    json!({ "roles": roles, "models": models, "maxTasks": MAX_TASKS })
}

/// `answer` with the agents whose models could not be read (read_unknown_models), if any.
fn with_unread(mut answer: Value, unread: Vec<Value>) -> Value {
    if !unread.is_empty() {
        answer["unread"] = json!(unread);
    }
    answer
}

impl Daemon {
    /// What the orchestration tools go by from their next call: what the person changed, over what Gasho has.
    pub(crate) fn guide_by(&self, settings: OrchestrationSettings) {
        *self.guide.lock().unwrap() = Arc::new(Guide::new(settings));
    }

    fn guide(&self) -> Arc<Guide> {
        self.guide.lock().unwrap().clone()
    }

    /// Whether the orchestration tools that the session `id` has answer, or the person has switched them off; None for
    /// one without them.
    pub(crate) fn orchestration(&self, id: &str) -> Option<bool> {
        let own = |m: &ManagedSession| m.orchestration.then_some(!m.switched.off);
        let of_claude = self.managed().find(id).and_then(own);
        of_claude
            .or_else(|| self.codex.orchestration(id))
            .or_else(|| self.acp_of(id)?.orchestration(id))
    }

    pub(crate) fn orchestrates(&self, id: &str) -> bool {
        self.orchestration(id) == Some(true)
    }

    /// Why the session `id` is not given the orchestration tools with an input, whatever it does now.
    pub(crate) fn orchestration_refused(&self, id: &str) -> Option<&'static str> {
        let acp = self.acp_of(id);
        if acp.as_ref().is_some_and(|a| a.flavor().kind == AgentKind::Qwen) {
            return Some("Qwen Code のセッションでは、オーケストレーションを使えません。");
        }
        let of_claude = self.managed().find(id).map(|m| (m.is_chat(), m.cwd.clone()));
        let (chat, cwd) = of_claude
            .or_else(|| Some((self.codex.is_chat(id), self.codex.cwd_of(id)?)))
            .or_else(|| Some((self.acp_chat(id), acp?.cwd_of(id)?)))?;
        if chat {
            Some(CHAT_NO_ORCHESTRATION)
        } else if self.subtask_of(id).is_some() {
            Some("ほかのセッションから任された作業のセッションでは、オーケストレーションを使えません。")
        } else {
            self.reaction_of_folder(&cwd)
                .map(|_| "Reaction の会話では、オーケストレーションを使えません。")
        }
    }

    /// A call of an orchestration tool from `gasho-daemon mcp`: the answer to tools/call, as `{ok: true, result}`.
    pub(crate) async fn orchestration_call(self: &Arc<Self>, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default();
        let me = self
            .session_of_key(s("key"))
            .and_then(|id| Some((self.orchestration(&id)?, id)));
        let answer = match me {
            Some((false, _)) => Err(tools::OFF.into()),
            None => Err("Gasho が、このセッションを見分けられないか、このセッションはオーケストレーションを使う設定で始まっていません。".into()),
            Some((true, me)) => match s("tool") {
                tools::ROSTER => {
                    let unread = self.read_unknown_models().await;
                    let guide = self.guide();
                    let limit_on = |o: &Offer| self.limit_on(o, guide.limits.worker.0);
                    Ok(with_unread(roster(&guide, &self.offered(), &limit_on), unread))
                }
                tools::DELEGATE => match arguments(req) {
                    Ok(call) => self.delegate(&me, call).await,
                    Err(e) => Err(e),
                },
                tools::COLLECT => match arguments(req) {
                    Ok(call) => self.collect(&me, call).await,
                    Err(e) => Err(e),
                },
                other => Err(format!("この版の gasho-daemon には、{other} がありません。")),
            },
        };
        let answer = match answer {
            Ok(v) => text_answer(v.to_string(), false),
            Err(e) => text_answer(e, true),
        };
        json!({ "ok": true, "result": answer })
    }

    /// Whether Codex, Antigravity and Qwen Code are found and logged in here.
    fn agents_available(&self) -> [bool; 3] {
        let s = self.state.lock().unwrap();
        [&s.codex, &s.antigravity, &s.qwen].map(|a| a.as_ref().is_some_and(|a| a.status == AgentStatus::Available))
    }

    /// Asks the agents available here for the models they offer when those are not known yet: most say them only once a
    /// session of theirs runs, and none may have. Gives those that did not say them, each with why (`unread` of the
    /// answers): none of their models is among `offered`.
    async fn read_unknown_models(self: &Arc<Self>) -> Vec<Value> {
        let agents = [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::Antigravity,
            AgentKind::Qwen,
        ];
        let unread = join_all(agents.map(|agent| async move {
            // Of its own: what is read after the call is answered is there for the next one.
            let reading = tokio::spawn(self.clone().read_models_of(agent));
            let why = match tokio::time::timeout(MODELS_WAIT, reading).await {
                Ok(Ok(Ok(()))) => return None,
                // What the agent said, among others.
                Ok(Ok(Err(e))) => aside(e),
                Ok(Err(e)) => e.to_string(),
                Err(_) => format!("{} 秒待っても、モデルの一覧を答えませんでした。", MODELS_WAIT.as_secs()),
            };
            log!("could not read the models of {agent} {why}");
            Some(json!({ "agent": agent, "reason": shown(&why) }))
        }));
        unread.await.into_iter().flatten().collect()
    }

    /// Asks `agent` for the models it offers, when it is available here and they are not known yet.
    async fn read_models_of(self: Arc<Self>, agent: AgentKind) -> Result<(), String> {
        let [codex, agy, qwen] = self.agents_available();
        let known = match agent {
            AgentKind::Claude => {
                let available = {
                    let s = self.state.lock().unwrap();
                    s.can_launch && s.claude.as_ref().is_some_and(|c| c.status == AgentStatus::Available)
                };
                if !available {
                    return Ok(());
                }
                if self
                    .accounts
                    .catalog(&self.accounts.default_id(Agent::Claude))
                    .is_none()
                {
                    self.refresh_model_catalogs().await;
                }
                // Those of the /model picker do too.
                self.offered().iter().any(|o| o.agent == agent)
            }
            AgentKind::Codex if codex => {
                self.read_codex_models().await?;
                self.codex_models().is_some()
            }
            AgentKind::Antigravity if agy => self.read_acp_models(&self.antigravity).await?,
            AgentKind::Qwen if qwen => self.read_acp_models(&self.qwen).await?,
            _ => return Ok(()),
        };
        known
            .then_some(())
            .ok_or_else(|| "モデルの一覧を答えませんでした。".to_string())
    }

    /// Whether the models of `sessions`' agent are known, once it was asked for them if need be: in a folder of
    /// gasho-daemon's own, so that the conversation opened for it is not one of a folder the person works in.
    async fn read_acp_models(&self, sessions: &AgySessions) -> Result<bool, String> {
        if sessions.models().is_none() {
            let folder = self.cfg.state_dir.join(crate::accounts::CATALOG_DIR);
            crate::model_catalog::make_folder(&folder)?;
            sessions.read_models(&folder.to_string_lossy(), None).await?;
        }
        Ok(sessions.models().is_some())
    }

    /// `on` as it is offered, also by the name that Claude Code's sessions say their model as ("Opus 5.5"); when it is
    /// not offered, as far as it is known.
    fn offer_for(&self, on: &OrchestrationModel) -> Offer {
        let offered = self.offered();
        let of_it =
            |o: &&Offer| o.agent == on.agent && o.account == on.account && (o.model == on.model || o.name == on.model);
        offered.iter().find(of_it).cloned().unwrap_or_else(|| Offer {
            agent: on.agent,
            name: on.model.clone(),
            model: on.model.clone(),
            efforts: Vec::new(),
            default_effort: None,
            account: on.account.clone(),
        })
    }

    /// The models a subtask can be started on now: those that the agents found and logged in here list, with their
    /// default accounts, and the API connections of Claude Code's.
    fn offered(&self) -> Vec<Offer> {
        let (claude, picker) = {
            let s = self.state.lock().unwrap();
            (
                s.claude.clone().filter(|_| s.can_launch),
                s.models.as_ref().map(|m| m.options.clone()).unwrap_or_default(),
            )
        };
        let [codex, agy, qwen] = self.agents_available();
        let mut offered = Vec::new();
        if let Some(c) = &claude {
            if c.status == AgentStatus::Available {
                match self.accounts.catalog(&self.accounts.default_id(Agent::Claude)) {
                    Some(models) => offered.extend(models.into_iter().map(|m| {
                        Offer {
                            agent: AgentKind::Claude,
                            efforts: m.effort_levels.iter().flatten().map(|e| e.to_string()).collect(),
                            default_effort: m
                                .resolved_model
                                .and_then(|id| default_effort(&id))
                                .map(|e| e.to_string()),
                            model: m.value,
                            name: m.display_name,
                            account: None,
                        }
                    })),
                    // Not read yet: the /model picker's, which take any effort level (Claude Code sets one they have).
                    None => offered.extend(
                        picker
                            .into_iter()
                            .filter(|m| !(c.subscription_type.as_deref() == Some("pro") && m.id.as_str() == "fable"))
                            .map(|m| Offer {
                                agent: AgentKind::Claude,
                                model: m.id.0,
                                name: m.name,
                                efforts: EFFORTS.map(String::from).to_vec(),
                                default_effort: None,
                                account: None,
                            }),
                    ),
                }
                // It stands for another of them.
                offered.retain(|o| o.model != "default");
            }
            let accounts = self.accounts.machine(true, false, false).claude;
            offered.extend(accounts.into_iter().flat_map(|a| a.accounts).filter_map(|a| {
                let api = a.api?;
                Some(Offer {
                    agent: AgentKind::Claude,
                    model: api.model,
                    name: api.name,
                    efforts: Vec::new(),
                    default_effort: None,
                    account: Some(a.id),
                })
            }));
        }
        for (agent, models) in [
            (AgentKind::Codex, codex.then(|| self.codex_models()).flatten()),
            (AgentKind::Antigravity, agy.then(|| self.antigravity.models()).flatten()),
            (AgentKind::Qwen, qwen.then(|| self.qwen.models()).flatten()),
        ] {
            offered.extend(models.into_iter().flatten().map(|m| Offer {
                agent,
                model: m.id,
                name: m.name,
                efforts: m.efforts,
                default_effort: None,
                account: None,
            }));
        }
        offered
    }
}

#[cfg(test)]
mod tests;
