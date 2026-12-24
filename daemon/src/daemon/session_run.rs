// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a plugin's daemon part runs with ctx.session.run (plugin API 1.31, 4rtofl/Gasho.Daemon#311; plugin_runs.rs): the
// agent of a session, with the account the session runs with and its connection (accounts.rs), as a session of it
// starts, so that it uses that account and sends the conversation nowhere else. The copies of a session (ask_copy.rs)
// run so too.
use gasho_protocol::{AgentKind, SessionRunWire};

use super::Daemon;
use crate::accounts::Agent;
use crate::managed::own_clean_env;
use crate::plugin_runs::RunSpec;

const NO_SESSION: &str = "このセッションは見つかりません。";
const NOT_THIS_AGENT: &str = "このエージェントのセッションでは、プラグインからエージェントを動かせません。";

impl Daemon {
    /// The agent of the session `session_id` and the account it runs with, or why it cannot be run.
    fn session_agent(&self, session_id: &str) -> Result<(Agent, String), String> {
        if self.codex.has(session_id) {
            let account = self
                .codex
                .account_of(session_id)
                .unwrap_or_else(|| self.accounts.default_id(Agent::Codex));
            return Ok((Agent::Codex, account));
        }
        if let Some(acp) = self.acp_of(session_id) {
            if acp.flavor().kind != AgentKind::Antigravity {
                return Err(NOT_THIS_AGENT.into());
            }
            let saved = acp
                .sessions()
                .into_iter()
                .find(|s| s.session_id == session_id)
                .and_then(|s| s.account);
            return Ok((Agent::Antigravity, self.agy_account(saved.as_deref())));
        }
        if !self.state.lock().unwrap().tracked.contains_key(session_id) {
            return Err(NO_SESSION.into());
        }
        let account = self
            .claude_account_of(session_id)
            .unwrap_or_else(|| self.accounts.default_id(Agent::Claude));
        Ok((Agent::Claude, account))
    }

    /// Whether the session's agent can be run, or why not.
    pub(super) fn session_runnable(&self, session_id: &str) -> Result<(Agent, String), String> {
        let (agent, account) = self.session_agent(session_id)?;
        self.accounts.usable(agent, &account)?;
        Ok((agent, account))
    }

    /// SessionWire.run of the session.
    pub(crate) fn plugin_run_wire(&self, session_id: &str) -> Option<SessionRunWire> {
        Some(match self.session_runnable(session_id) {
            Ok(_) => SessionRunWire { ok: true, reason: None },
            Err(reason) => SessionRunWire {
                ok: false,
                reason: Some(reason),
            },
        })
    }

    /// How to run the agent of the session `session_id` for a daemon part: its program, with gasho-daemon's own
    /// environment cleaned (as its sessions start) and the session's account's, its folder made ready.
    pub(crate) fn plugin_run(&self, session_id: &str) -> Result<RunSpec, String> {
        let (agent, account) = self.session_runnable(session_id)?;
        Ok(self.run_spec(agent, &account))
    }

    /// How to run `agent` with the account `account` (see plugin_run).
    pub(super) fn run_spec(&self, agent: Agent, account: &str) -> RunSpec {
        let program = match agent {
            Agent::Claude => &self.cfg.claude_bin,
            Agent::Codex => &self.cfg.codex_bin,
            Agent::Antigravity => &self.cfg.agy_bin,
        };
        let mut env: Vec<(String, String)> = own_clean_env().into_iter().collect();
        // Not a terminal: no colors in what the daemon part reads.
        env.push(("NO_COLOR".into(), "1".into()));
        env.extend(self.accounts.prepare(agent, account));
        RunSpec {
            program: program.clone(),
            env,
        }
    }
}

#[cfg(test)]
mod tests;
