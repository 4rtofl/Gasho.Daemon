// What the Gasho server asks of the accounts (4rtofl/Gasho.Daemon#132): logging in, typing Claude Code's code, giving a
// login up, logging out and switching the default. The accounts themselves are accounts.rs's; here the daemon follows a
// change of the default: Claude Code's usage limits are read with the new one, and Codex's app-server starts again.
use std::sync::Arc;

use gasho_protocol::{CommandResult, DaemonToHub, HubToDaemon, Int};

use super::{Daemon, spawn};
use crate::accounts::Agent;
use crate::launch::{error, result};
use crate::log;

const NO_AGENT: &str = "この種類のエージェントのアカウントは扱えません。";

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
            } => spawn(self, move |d| async move {
                let r = match Agent::of(agent) {
                    None => error(NO_AGENT),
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

    /// Follows a change of `agent`'s login (`changed`): Claude Code's usage limits are those of the new default, and
    /// Codex's app-server starts again with it (giving how many of its turns stopped). Its state is read again.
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
                    d.reading.plan_usage.set_env(d.accounts.default_env(Agent::Claude));
                    spawn(&d, |d| async move { d.refresh_claude().await });
                    None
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

    /// A login saved an account, or one was logged out: the states are read again and told.
    fn after_login(self: &Arc<Self>, agent: Agent) {
        match agent {
            Agent::Claude => spawn(self, |d| async move { d.refresh_claude().await }),
            Agent::Codex => spawn(self, |d| async move { d.refresh_codex().await }),
        }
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
