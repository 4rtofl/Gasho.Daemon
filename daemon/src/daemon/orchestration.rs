// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon does with the orchestration tools of a session (orchestration.rs; 4rtofl/Gasho.Epic#1735).
// `gasho-daemon mcp` passes each call over the control socket (op orchestration.call), naming its session by the key it
// was started with (screen.rs keeps the keys). Any program of the person's can call the socket, and a session's agent can
// read its own key: so what a call may do is decided here, by the session the key names, and never by what the call says.
use std::sync::Arc;

use gasho_protocol::{AgentKind, AgentStatus};
use serde_json::{Value, json};

use super::Daemon;
use crate::accounts::Agent;
use crate::orchestration::profiles::{self, ROLES, Role};
use crate::orchestration::{self as tools, EFFORTS, MAX_TASKS};
use crate::senju::tools::text_answer;

mod collect;
pub(super) mod delegate;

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
                tools::ROSTER => Ok(roster(&self.offered())),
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

    /// The models a subtask can be started on now: those that the agents found and logged in here list, with their
    /// default accounts, and the API connections of Claude Code's.
    fn offered(&self) -> Vec<Offer> {
        let (claude, picker, codex, agy, qwen) = {
            let s = self.state.lock().unwrap();
            let on =
                |a: &Option<gasho_protocol::AgentInfo>| a.as_ref().is_some_and(|a| a.status == AgentStatus::Available);
            (
                s.claude.clone().filter(|_| s.can_launch),
                s.models.as_ref().map(|m| m.options.clone()).unwrap_or_default(),
                on(&s.codex),
                on(&s.antigravity),
                on(&s.qwen),
            )
        };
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
