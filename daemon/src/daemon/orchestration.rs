// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon does with the orchestration tools of a session (orchestration.rs; 4rtofl/Gasho.Epic#1735).
// `gasho-daemon mcp` passes each call over the control socket (op orchestration.call), naming its session by the key it
// was started with (screen.rs keeps the keys). Any program of the person's can call the socket, and a session's agent can
// read its own key: so what a call may do is decided here, by the session the key names, and never by what the call says.
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{AgentKind, AgentStatus};
use serde_json::{Value, json};

use super::Daemon;
use crate::accounts::Agent;
use crate::antigravity::AgySessions;
use crate::log;
use crate::orchestration::profiles::{self, ROLES, Role};
use crate::orchestration::{self as tools, EFFORTS, MAX_TASKS};
use crate::senju::tools::text_answer;

mod collect;
pub(super) mod delegate;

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
    /// An API connection of Claude Code's: the account that runs it, and no other model.
    account: Option<String>,
}

/// The models to give work of `role` to among those `offered`, the best first.
fn candidates<'a>(role: &Role, offered: &'a [Offer]) -> Vec<&'a Offer> {
    role.candidates
        .iter()
        .filter_map(|(agent, model)| {
            offered
                .iter()
                .find(|o| o.agent == *agent && o.model == *model && o.account.is_none())
        })
        .collect()
}

/// The arguments of a call, as its tool takes them.
fn arguments<T: serde::de::DeserializeOwned>(req: &Value) -> Result<T, String> {
    let given = req.get("arguments").cloned().unwrap_or(json!({}));
    serde_json::from_value(given).map_err(|e| format!("引数を読めませんでした：{e}"))
}

/// orchestration_roster's answer.
fn roster(offered: &[Offer]) -> Value {
    let named = |o: &Offer| json!({ "agent": o.agent, "model": o.model });
    let roles: Vec<(&str, Vec<&Offer>)> = ROLES.iter().map(|r| (r.name, candidates(r, offered))).collect();
    let models: Vec<Value> = offered
        .iter()
        .map(|o| {
            let mut m = named(o);
            m["name"] = json!(o.name);
            m["efforts"] = json!(o.efforts);
            if let Some(a) = &o.account {
                m["account"] = json!(a);
            } else if let Some(p) = profiles::profile(o.agent, &o.model) {
                m["tags"] = json!(p.tags);
                m["note"] = json!(p.note);
            }
            let good_at: Vec<&str> = roles
                .iter()
                .filter(|(_, c)| c.contains(&o))
                .map(|(name, _)| *name)
                .collect();
            m["roles"] = json!(good_at);
            m
        })
        .collect();
    let roles: Vec<Value> = roles
        .into_iter()
        .map(|(name, c)| json!({ "role": name, "candidates": c.into_iter().map(named).collect::<Vec<_>>() }))
        .collect();
    json!({ "roles": roles, "models": models, "maxTasks": MAX_TASKS })
}

impl Daemon {
    /// Whether the session `id` was started with the orchestration tools.
    fn orchestrates(&self, id: &str) -> bool {
        self.managed().find(id).is_some_and(|m| m.orchestration)
            || self.codex.orchestrates(id)
            || self.acp_of(id).is_some_and(|a| a.orchestrates(id))
    }

    /// A call of an orchestration tool from `gasho-daemon mcp`: the answer to tools/call, as `{ok: true, result}`.
    pub(crate) async fn orchestration_call(self: &Arc<Self>, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default();
        let answer = match self.session_of_key(s("key")).filter(|id| self.orchestrates(id)) {
            None => Err("Gasho が、このセッションを見分けられないか、このセッションはオーケストレーションを使う設定で始まっていません。".into()),
            Some(me) => match s("tool") {
                tools::ROSTER => {
                    self.read_unknown_models().await;
                    Ok(roster(&self.offered()))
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

    /// Has the agents available here asked for the models they offer when those are not known yet: most say them only
    /// once a session of theirs runs, and none may have. One that does not say them in MODELS_WAIT is left out of
    /// `offered`, until it has.
    async fn read_unknown_models(self: &Arc<Self>) {
        let d = self.clone();
        // Of its own: what is read after the call is answered is there for the next one.
        let reading = tokio::spawn(async move {
            let [codex, agy, qwen] = d.agents_available();
            tokio::join!(
                d.read_unknown_claude_models(),
                d.read_unknown_codex_models(codex),
                d.read_unknown_acp_models(&d.antigravity, agy),
                d.read_unknown_acp_models(&d.qwen, qwen),
            );
        });
        if tokio::time::timeout(MODELS_WAIT, reading).await.is_err() {
            log!("some agents have not said their models in time");
        }
    }

    async fn read_unknown_claude_models(self: &Arc<Self>) {
        if self
            .accounts
            .catalog(&self.accounts.default_id(Agent::Claude))
            .is_none()
        {
            self.refresh_model_catalogs().await;
        }
    }

    async fn read_unknown_codex_models(self: &Arc<Self>, available: bool) {
        if !available || self.codex_models().is_some() {
            return;
        }
        self.read_codex_acp_models().await;
        // Without codex-acp's, the app-server's.
        if self.codex_models().is_none()
            && let Err(e) = self.codex.read_models_now().await
        {
            log!("could not read Codex's models {e}");
        }
    }

    /// In a folder of gasho-daemon's own: the conversation opened for it is not one of a folder the person works in.
    async fn read_unknown_acp_models(&self, sessions: &AgySessions, available: bool) {
        if !available || sessions.models().is_some() {
            return;
        }
        let folder = self.cfg.state_dir.join(crate::accounts::CATALOG_DIR);
        let read = match crate::model_catalog::make_folder(&folder) {
            Ok(()) => sessions.read_models(&folder.to_string_lossy(), None).await,
            Err(e) => Err(e),
        };
        if let Err(e) = read {
            log!("could not read the models of {} {e}", sessions.flavor().name);
        }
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
                    Some(models) => offered.extend(models.into_iter().map(|m| Offer {
                        agent: AgentKind::Claude,
                        efforts: m.effort_levels.iter().flatten().map(|e| e.to_string()).collect(),
                        model: m.value,
                        name: m.display_name,
                        account: None,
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
                account: None,
            }));
        }
        offered
    }
}

#[cfg(test)]
mod tests;
