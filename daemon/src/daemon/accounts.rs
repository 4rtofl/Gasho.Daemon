// What the Gasho server asks of the accounts (4rtofl/Gasho.Daemon#132): logging in, typing Claude Code's code, giving a
// login up, logging out and switching the default. The accounts themselves are accounts.rs's; here the daemon follows a
// change of the default: Codex's app-server starts again with the new one.
//
// While the Beta feature session-accounts is enabled, each session of Claude Code runs with an account of its own
// (4rtofl/Gasho.Epic#498): the one it was started with (ManagedSession::account), which what runs for it uses too.
// While codex-account-servers is, so does each session of Codex (4rtofl/Gasho.Epic#499), in the app-server of its
// account (codex_sessions.rs): switching the default then starts nothing again.
use std::sync::Arc;

use gasho_protocol::{AgentKind, CommandResult, DaemonToHub, HubToDaemon, Int};

use super::beta::{CODEX_ACCOUNT_SERVERS, SESSION_ACCOUNTS};
use super::{Daemon, spawn};
use crate::accounts::Agent;
use crate::launch::{error, result};
use crate::log;
use crate::sessions::{AgentRow, list_agents};

const NO_AGENT: &str = "この種類のエージェントのアカウントは扱えません。";
const NO_PICK: &str = "この gasho-daemon では、セッションのアカウントを選べません（Beta 機能 session-accounts が有効なときだけ選べます）。";
const NO_PICK_CODEX: &str = "この gasho-daemon では、Codex のセッションのアカウントを選べません（Beta 機能 codex-account-servers が有効なときだけ選べます）。";
const NO_PICK_HERE: &str = "このエージェントのセッションでは、アカウントを選べません。";
const UNKNOWN_ACCOUNT: &str = "そのアカウントは、この working server に保存されていません。";
const IN_USE: &str = "このアカウントを使っているセッションがあります。";

impl Daemon {
    /// Answers account.*; gives back the rest.
    pub(super) fn on_account_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let reply = |d: &Daemon, request_id, result| d.hub.send(DaemonToHub::CommandResult { request_id, result });
        match m {
            H::AccountLoginStart { request_id, agent } => spawn(self, move |d| async move {
                let r = match Agent::of(agent) {
                    None => error(NO_AGENT),
                    Some(agent) => match d.accounts.login_start(agent).await {
                        Ok(login) => CommandResult {
                            login: Some(login),
                            ..result(true)
                        },
                        Err(e) => error(e),
                    },
                };
                reply(&d, request_id, r);
            }),
            H::AccountLoginCode {
                request_id,
                login_id,
                code,
            } => spawn(self, move |d| async move {
                let r = match d.accounts.login_code(&login_id, &code).await {
                    Ok(()) => {
                        d.after_login(Agent::Claude);
                        result(true)
                    }
                    Err(e) => error(e),
                };
                reply(&d, request_id, r);
            }),
            H::AccountLoginCancel { request_id, login_id } => {
                let r = match self.accounts.login_cancel(&login_id) {
                    Ok(()) => result(true),
                    Err(e) => error(e),
                };
                reply(self, request_id, r);
            }
            H::AccountLogout {
                request_id,
                agent,
                account,
                force,
            } => spawn(self, move |d| async move {
                let in_use = match Agent::of(agent) {
                    Some(Agent::Claude) if force != Some(true) => d.sessions_with_account(&account),
                    Some(Agent::Codex) if force != Some(true) && d.codex_picks_accounts() => {
                        d.codex.sessions_with_account(&account)
                    }
                    _ => Vec::new(),
                };
                let r = match Agent::of(agent) {
                    None => error(NO_AGENT),
                    Some(_) if !in_use.is_empty() => CommandResult {
                        in_use: Some(in_use),
                        ..error(IN_USE)
                    },
                    Some(Agent::Codex) if d.codex_picks_accounts() => d.log_codex_out(&account).await,
                    Some(agent) => match d.accounts.logout(agent, &account).await {
                        Ok(default_changed) => {
                            let stopped = d.default_changed(agent, default_changed).await;
                            if !default_changed {
                                d.after_login(agent);
                            }
                            CommandResult {
                                stopped_turns: stopped.filter(|n| *n > 0).map(|n| Int(n as i64)),
                                ..result(true)
                            }
                        }
                        Err(e) => error(e),
                    },
                };
                reply(&d, request_id, r);
            }),
            H::AccountDefaultSet {
                request_id,
                agent,
                account,
            } => spawn(self, move |d| async move {
                let r = match Agent::of(agent) {
                    None => error(NO_AGENT),
                    Some(agent) => match d.accounts.set_default(agent, &account).await {
                        Ok(changed) => {
                            let stopped = d.default_changed(agent, changed).await;
                            CommandResult {
                                stopped_turns: stopped.map(|n| Int(n as i64)),
                                ..result(true)
                            }
                        }
                        Err(e) => error(e),
                    },
                };
                reply(&d, request_id, r);
            }),
            m => return Some(m),
        }
        None
    }

    /// Follows a change of `agent`'s login (`changed`): Codex's app-server starts again with the new default (giving how
    /// many of its turns stopped). Its state is read again.
    fn default_changed(
        self: &Arc<Self>,
        agent: Agent,
        changed: bool,
    ) -> impl Future<Output = Option<usize>> + Send + 'static {
        let d = self.clone();
        async move {
            if !changed {
                return (agent == Agent::Codex).then_some(0);
            }
            match agent {
                Agent::Claude => {
                    spawn(&d, |d| async move { d.refresh_claude().await });
                    None
                }
                // Each session goes on in its account's app-server: the new ones start with the new default.
                Agent::Codex if d.codex_picks_accounts() => {
                    spawn(&d, |d| async move { d.refresh_codex().await });
                    Some(0)
                }
                Agent::Codex => {
                    let stopped = d.codex.restart_server().await;
                    if stopped > 0 {
                        log!("{stopped} turns of Codex stopped as its account was switched");
                    }
                    spawn(&d, |d| async move { d.refresh_codex().await });
                    Some(stopped)
                }
            }
        }
    }

    /// Logs Codex's account `account` out while sessions of Codex run in their accounts' app-servers: its app-server
    /// is stopped first, while its folder is there, and its sessions (with `force`) go on with the default.
    async fn log_codex_out(self: &Arc<Self>, account: &str) -> CommandResult {
        let stopped = self.codex.stop_account(account).await;
        let r = self.accounts.logout(Agent::Codex, account).await;
        // Kept when it could not be logged out.
        let to = match r {
            Ok(_) => self.accounts.default_id(Agent::Codex),
            Err(_) => account.to_string(),
        };
        self.codex.move_account(account, &to).await;
        match r {
            Ok(_) => {
                self.after_login(Agent::Codex);
                CommandResult {
                    stopped_turns: (stopped > 0).then_some(Int(stopped as i64)),
                    ..result(true)
                }
            }
            Err(e) => error(e),
        }
    }

    /// A login saved an account, or one was logged out: the states are read again and told.
    fn after_login(self: &Arc<Self>, agent: Agent) {
        match agent {
            Agent::Claude => spawn(self, |d| async move { d.refresh_claude().await }),
            Agent::Codex => spawn(self, |d| async move { d.refresh_codex().await }),
        }
    }

    /// Whether sessions of Claude Code pick their accounts (the Beta feature session-accounts).
    pub(crate) fn picks_accounts(&self) -> bool {
        self.beta_enabled(SESSION_ACCOUNTS)
    }

    /// Whether sessions of Codex pick their accounts, each account in use having an app-server of its own (the Beta
    /// feature codex-account-servers).
    pub(crate) fn codex_picks_accounts(&self) -> bool {
        self.beta_enabled(CODEX_ACCOUNT_SERVERS)
    }

    /// The account of Claude Code the session `session_id` (also by an id it had before /clear) runs with, while
    /// sessions pick their accounts: the one it was started with while that is saved, else the default. None while they
    /// do not: what runs for it goes on as before (with the default account, or gasho-daemon's own environment).
    pub(crate) fn claude_account_of(&self, session_id: &str) -> Option<String> {
        if !self.picks_accounts() {
            return None;
        }
        let own = self.managed().find(session_id).and_then(|m| m.account.clone());
        Some(
            own.filter(|a| self.accounts.has(Agent::Claude, a))
                .unwrap_or_else(|| self.accounts.default_id(Agent::Claude)),
        )
    }

    /// The account of Claude Code (of Codex, for `agent` Codex) a session starts with: `asked` (session.launch,
    /// session.fork and session.resume's `account`, which only a gasho-daemon that picks the agent's accounts takes, of
    /// an account it has), else `otherwise` (a fork's source's, a conversation's last), else the default.
    pub(crate) fn account_to_start(
        &self,
        agent: Option<AgentKind>,
        asked: Option<&str>,
        otherwise: Option<String>,
    ) -> Result<String, String> {
        let codex = agent == Some(AgentKind::Codex);
        let of = if codex { Agent::Codex } else { Agent::Claude };
        let Some(asked) = asked else {
            return Ok(otherwise.unwrap_or_else(|| self.accounts.default_id(of)));
        };
        if codex && !self.codex_picks_accounts() {
            return Err(NO_PICK_CODEX.into());
        }
        if !codex && !self.picks_accounts() {
            return Err(NO_PICK.into());
        }
        if !matches!(agent, None | Some(AgentKind::Claude | AgentKind::Codex)) {
            return Err(NO_PICK_HERE.into());
        }
        if !self.accounts.has(of, asked) {
            return Err(UNKNOWN_ACCOUNT.into());
        }
        Ok(asked.to_string())
    }

    /// What `claude agents` runs with besides gasho-daemon's environment: the account `account` (while saved, else the
    /// default) while sessions pick their accounts; nothing, as before, while they do not. Every account's folder links
    /// to "home"'s sessions, so each lists them all.
    pub(crate) fn claude_list_env(&self, account: Option<&str>) -> Vec<(String, String)> {
        if !self.picks_accounts() {
            return Vec::new();
        }
        let id = account
            .filter(|a| self.accounts.has(Agent::Claude, a))
            .map_or_else(|| self.accounts.default_id(Agent::Claude), String::from);
        self.accounts.env(Agent::Claude, &id)
    }

    /// Claude Code's sessions (`claude agents --json`), listed with claude_list_env.
    pub(crate) async fn list_claude(&self, account: Option<&str>) -> Result<Vec<AgentRow>, String> {
        list_agents(&self.cfg.claude_bin, &self.claude_list_env(account)).await
    }

    /// The sessions started from Gasho, running or hibernated, that run with Claude Code's account `account`, while
    /// sessions pick their accounts.
    fn sessions_with_account(&self, account: &str) -> Vec<String> {
        if !self.picks_accounts() {
            return Vec::new();
        }
        self.managed()
            .all()
            .filter(|m| m.account.as_deref() == Some(account))
            .map(|m| m.session_id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use gasho_protocol::{AgentStatus, HubToDaemon};

    use super::super::trial::tests::{last_of, make};
    use crate::machine::ClaudeInfo;

    const SECRET: &str = "sk-ant-oat01-GashoTestSecretToken";
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    #[tokio::test]
    async fn the_capabilities_and_a_commands_result_hold_neither_a_login_file_nor_the_code_sent() {
        let dir = tempfile::tempdir().unwrap();
        let account = dir.path().join("accounts/claude").join(ID);
        std::fs::create_dir_all(&account).unwrap();
        std::fs::create_dir_all(dir.path().join("claude-dir")).unwrap();
        let login = format!(r#"{{"accessToken":"{SECRET}"}}"#);
        std::fs::write(account.join(".credentials.json"), &login).unwrap();
        std::fs::write(dir.path().join("claude-dir/.credentials.json"), &login).unwrap();
        std::fs::write(
            dir.path().join("accounts.json"),
            format!(r#"{{"claude":{{"default":"{ID}","accounts":["{ID}"]}}}}"#),
        )
        .unwrap();
        let (d, mut sent) = make(dir.path());
        d.state.lock().unwrap().claude = Some(ClaudeInfo {
            status: AgentStatus::Available,
            subscription_type: None,
            version: None,
        });
        d.emit_capabilities();
        let capabilities = last_of(&mut sent, "capabilities").to_string();
        assert!(capabilities.contains(ID), "{capabilities}");
        assert!(!capabilities.contains(SECRET), "{capabilities}");

        d.on_hub_message(HubToDaemon::AccountLoginCode {
            request_id: "r".into(),
            login_id: "gone".into(),
            code: "c0de-typed-by-the-person".into(),
        });
        let result = loop {
            let m: serde_json::Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == "r" {
                break m["result"].to_string();
            }
        };
        assert!(result.contains("\"ok\":false"), "{result}");
        assert!(!result.contains("c0de") && !result.contains(SECRET), "{result}");
    }
}
