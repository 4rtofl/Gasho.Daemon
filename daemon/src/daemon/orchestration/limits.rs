// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon knows of the usage limits of the plans that the subtasks run on (4rtofl/Gasho.Epic#1737): as
// usage.get last read them, for the screens or for a subtask, and those that a session stopped at. A model whose limits
// cannot be read is used: nothing is known against it.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;
use gasho_protocol::{AgentKind, OrchestrationLimit, OrchestrationLimitKind, UsageAgent};

use super::super::Daemon;
use super::super::reads::Limits;
use super::Offer;
use crate::accounts::Agent;
use crate::log;
use crate::orchestration::Task;
use crate::orchestration::limits::{Hit, Window, near, windows_of_antigravity, windows_of_claude, windows_of_codex};
use crate::util::{aside, now_ms};

/// How old what was read may be to go by it; as long, a plan is not asked for again, nor after it did not answer.
const FRESH_MS: i64 = 5 * 60_000;
/// How long a call waits for the limits it has read. What comes later is there for the next one.
const READ_WAIT: Duration = Duration::from_secs(10);
/// How long the models of a limit that a session stopped at are not used when nothing tells when it is reset: shorter
/// than any window of the plans, and one more try costs one session that stops again.
pub(super) const UNTOLD_MS: i64 = 60 * 60_000;

/// A plan: an agent's, and the account (its id) it is of.
pub(super) type Plan = (Agent, String);

#[derive(Default)]
pub(crate) struct KnownLimits {
    read: Mutex<HashMap<Plan, Read>>,
    reached: Mutex<Vec<Reached>>,
}

#[derive(Default)]
struct Read {
    asked_at: i64,
    at: i64,
    windows: Vec<Window>,
}

/// A limit that a session stopped at.
struct Reached {
    plan: Plan,
    window: Window,
    /// Until when its models are not used (ms).
    until: i64,
}

impl KnownLimits {
    /// Takes in the limits of `plan`, read at `at`.
    pub(super) fn told(&self, plan: Plan, windows: Vec<Window>, at: i64) {
        let read = Read {
            asked_at: at,
            at,
            windows,
        };
        self.read.lock().unwrap().insert(plan, read);
    }

    /// A session stopped at the limit `window` of `plan`, at `at`.
    pub(super) fn stopped_at(&self, plan: Plan, window: Window, at: i64) {
        let until = window.resets_at.unwrap_or(at + UNTOLD_MS);
        self.reached.lock().unwrap().push(Reached { plan, window, until });
    }

    /// The account `gone` of `agent` is `into` now: a limit that a session stopped at holds for that one. What was read
    /// is read again.
    pub(in crate::daemon) fn rename(&self, agent: Agent, gone: &str, into: &str) {
        for r in self.reached.lock().unwrap().iter_mut() {
            if r.plan.0 == agent && r.plan.1 == gone {
                r.plan.1 = into.into();
            }
        }
        self.read.lock().unwrap().remove(&(agent, gone.to_string()));
    }

    /// The limit of `plan` that keeps its model `id`, shown as `name`, from being used now: one that a session stopped
    /// at or that was read as used up, or one used up to `from` percent.
    pub(super) fn on(&self, plan: &Plan, id: &str, name: &str, from: i64, now: i64) -> Option<OrchestrationLimit> {
        let agent = match plan.0 {
            Agent::Claude => AgentKind::Claude,
            Agent::Codex => AgentKind::Codex,
            Agent::Antigravity => AgentKind::Antigravity,
        };
        {
            let mut reached = self.reached.lock().unwrap();
            reached.retain(|r| r.until > now);
            let of_it = reached
                .iter()
                .filter(|r| r.plan == *plan && r.window.models.have(id, name));
            if let Some(r) = of_it.max_by_key(|r| r.until) {
                return Some(r.window.told(agent, &plan.1, OrchestrationLimitKind::Reached));
            }
        }
        let read = self.read.lock().unwrap();
        let read = read.get(plan).filter(|r| now - r.at < FRESH_MS)?;
        near(&read.windows, id, name, from as f64, now).map(|w| {
            let kind = match w.used_up() {
                true => OrchestrationLimitKind::Reached,
                false => OrchestrationLimitKind::Near,
            };
            w.told(agent, &plan.1, kind)
        })
    }

    /// The plans among `plans` that were not asked for lately, each once: they are taken to be asked for now.
    pub(super) fn due(&self, plans: Vec<Plan>, now: i64) -> Vec<Plan> {
        let mut read = self.read.lock().unwrap();
        plans
            .into_iter()
            .filter(|p| {
                let r = read.entry(p.clone()).or_default();
                let due = now - r.asked_at >= FRESH_MS;
                if due {
                    r.asked_at = now;
                }
                due
            })
            .collect()
    }

    fn windows(&self, plan: &Plan) -> Vec<Window> {
        self.read
            .lock()
            .unwrap()
            .get(plan)
            .map(|r| r.windows.clone())
            .unwrap_or_default()
    }
}

impl Daemon {
    /// usage.get read the limits of `agent`'s account `account`.
    pub(in crate::daemon) fn limits_read(&self, agent: Agent, account: &str, limits: &Limits) {
        let windows = match limits {
            Limits::Claude(u) => windows_of_claude(u),
            Limits::Codex(l) => windows_of_codex(l),
            Limits::Antigravity(u) => windows_of_antigravity(u),
        };
        self.limits.told((agent, account.into()), windows, now_ms());
    }

    /// The plan that `offer` runs on; none for an API connection and for Qwen Code, which have none to read.
    pub(super) fn plan_of(&self, offer: &Offer) -> Option<Plan> {
        let agent = Agent::of(offer.agent).filter(|_| offer.account.is_none())?;
        Some((agent, self.accounts.default_id(agent)))
    }

    /// The usage limit that keeps `offer` from being used now, with models spared from `from` percent on.
    pub(super) fn limit_on(&self, offer: &Offer, from: i64) -> Option<OrchestrationLimit> {
        let plan = self.plan_of(offer)?;
        self.limits.on(&plan, &offer.model, &offer.name, from, now_ms())
    }

    /// Reads the limits of the plans that `tasks` may run on, but for those read lately.
    pub(super) async fn read_limits_for(self: &Arc<Self>, tasks: &[Task]) {
        let (guide, offered) = (self.guide(), self.offered());
        let meant = |o: &&Offer| {
            tasks.iter().any(|t| {
                t.agent.is_none_or(|a| a == o.agent)
                    && match t.by_role() {
                        Some(name) => guide.role(name).is_some_and(|r| r.candidates.iter().any(|c| o.is(c))),
                        None => t.model.as_ref() == Some(&o.model),
                    }
            })
        };
        let plans = offered.iter().filter(meant).filter_map(|o| self.plan_of(o)).collect();
        self.read_plans(self.limits.due(plans, now_ms())).await;
    }

    pub(super) async fn read_plans(self: &Arc<Self>, plans: Vec<Plan>) {
        let reads = plans.into_iter().map(|(agent, account)| {
            let d = self.clone();
            let kind = match agent {
                Agent::Claude => UsageAgent::Claude,
                Agent::Codex => UsageAgent::Codex,
                Agent::Antigravity => UsageAgent::Antigravity,
            };
            // Of its own: it goes on when it is no longer waited for.
            tokio::spawn(async move {
                if let Err(e) = d.usage_of(Some(kind), Some(&account)).await {
                    log!(
                        "could not read the usage limits of {kind}'s account {account}; its models are used: {e}",
                        e = aside(&e)
                    );
                }
            })
        });
        let _ = tokio::time::timeout(READ_WAIT, join_all(reads)).await;
    }

    /// A session on `offer` stopped at a usage limit at `at`, of which its agent said `hit`: its models are not used
    /// until it is reset. `account`: the one the session ran with.
    pub(super) async fn limit_reached(
        self: &Arc<Self>,
        offer: &Offer,
        account: Option<&str>,
        hit: Hit,
        at: i64,
    ) -> OrchestrationLimit {
        let plan =
            Agent::of(offer.agent).map(|a| (a, account.map_or_else(|| self.accounts.default_id(a), String::from)));
        let mut read = Vec::new();
        if let Some(p) = &plan {
            // What was read before it stopped may not have it as used up.
            self.read_plans(vec![p.clone()]).await;
            read = self.limits.windows(p);
        }
        let window = hit.window_in(&read, offer.agent, &offer.model, &offer.name);
        let account = plan.as_ref().map(|p| p.1.clone()).unwrap_or_default();
        let limit = window.told(offer.agent, &account, OrchestrationLimitKind::Reached);
        if let Some(p) = plan {
            self.limits.stopped_at(p, window, at);
        }
        limit
    }
}
