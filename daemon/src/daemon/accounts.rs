// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the Gasho server asks of the accounts (4rtofl/Gasho.Daemon#132): logging in, typing Claude Code's code, giving a
// login up, logging out and switching the default. The accounts themselves are accounts.rs's; here the daemon follows a
// change of the default: Codex's app-server starts again with the new one.
//
// Each session of Claude Code runs with an account of its own (4rtofl/Gasho.Epic#498): the one it was started with
// (ManagedSession::account), which what runs for it uses too. So does each session of Codex (4rtofl/Gasho.Epic#499),
// in the app-server of its account (codex_sessions.rs): switching the default starts nothing again.
//
// An account of Claude Code may be an API connection (4rtofl/Gasho.Epic#715), which `gasho-daemon account` adds and
// removes through the control socket. A session that runs with one keeps it: what runs for it reaches the same API,
// and it never goes on with another account.
//
// While the Beta feature unified-accounts is enabled (4rtofl/Gasho.Daemon#231), the accounts of Antigravity are
// managed too: each session of Antigravity runs with its own (antigravity.rs keeps it), and the Gasho server may add an
// API connection (account.api.add), its key passed on from the screen without being kept or logged on the way.
// Disabled, Antigravity's sessions run with "home" as before, and neither is answered.
//
// The person may say which accounts of Claude Code are in the Cyber Verification Program (account.cvp.set,
// 4rtofl/Gasho.Epic#1069): the sessions Gasho started with them show it (SessionInfo.cvp, see session_cvp). Reading
// the program's status from a refusal of the API in the transcript is left to 4rtofl/Gasho.Epic#1080.
use std::sync::Arc;

use gasho_protocol::{AgentKind, CommandResult, CvpSource, DaemonToHub, HubToDaemon, Int, SessionCvp};
use serde_json::{Value, json};

use super::beta::UNIFIED_ACCOUNTS;
use super::{Daemon, spawn};
use crate::accounts::{Agent, ApiConn, HOME, key_of};
use crate::control::failure;
use crate::launch::{error, result};
use crate::log;
use crate::sessions::{AgentRow, list_agents};

const NO_AGENT: &str = "この種類のエージェントのアカウントは扱えません。";
const NO_PICK_HERE: &str = "このエージェントのセッションでは、アカウントを選べません。";
const UNKNOWN_ACCOUNT: &str = "そのアカウントは、この working server に保存されていません。";
const IN_USE: &str = "このアカウントを使っているセッションがあります。";
const NO_CVP: &str = "この種類のエージェントのアカウントでは、CVP を扱えません。";

impl Daemon {
    /// Answers account.*; gives back the rest.
    pub(super) fn on_account_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        use HubToDaemon as H;
        let reply = |d: &Daemon, request_id, result| d.hub.send(DaemonToHub::CommandResult { request_id, result });
        match m {
            H::AccountLoginStart { request_id, agent } => spawn(self, move |d| async move {
                let r = match d.agent_here(agent) {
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
                    Ok(agent) => {
                        d.after_login(agent);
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
                let in_use = match d.agent_here(agent) {
                    // An API connection refuses to be logged out (accounts.rs) before it is looked at.
                    Some(Agent::Claude) if force != Some(true) && !d.accounts.is_api(&account) => {
                        d.sessions_with_account(&account)
                    }
                    Some(Agent::Codex) if force != Some(true) => {
                        let mut in_use = d.codex.sessions_with_account(&account);
                        in_use.extend(d.codex_acp.sessions_with_account(&account));
                        in_use
                    }
                    Some(Agent::Antigravity) if force != Some(true) => d.antigravity.sessions_with_account(&account),
                    _ => Vec::new(),
                };
                let r = match d.agent_here(agent) {
                    None => error(NO_AGENT),
                    Some(_) if !in_use.is_empty() => CommandResult {
                        in_use: Some(in_use),
                        ..error(IN_USE)
                    },
                    Some(Agent::Codex) => d.log_codex_out(&account).await,
                    Some(Agent::Antigravity) => d.log_agy_out(&account).await,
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
                let r = match d.agent_here(agent) {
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
            H::AccountCvpSet {
                request_id,
                agent,
                account,
                enabled,
            } => spawn(self, move |d| async move {
                let r = if agent != AgentKind::Claude {
                    error(NO_CVP)
                } else {
                    match d.accounts.set_cvp(&account, enabled).await {
                        Ok(changed) => {
                            // Its sessions show the setting at once.
                            if changed {
                                d.emit_sessions();
                            }
                            result(true)
                        }
                        Err(e) => error(e),
                    }
                };
                reply(&d, request_id, r);
            }),
            H::AccountApiAdd {
                request_id,
                name,
                url,
                model,
                context_tokens,
                key,
            } => spawn(self, move |d| async move {
                // Neither the URL nor the key is logged.
                log!("account.api.add from the Gasho server");
                let r = if !d.agy_accounts_on() {
                    error("この gasho-daemon では、画面から API 接続を足せません。")
                } else {
                    let tokens = match context_tokens.map(|n| u64::try_from(n.0)) {
                        Some(Err(_)) => Some(0),
                        Some(Ok(n)) => Some(n),
                        None => None,
                    };
                    let checked = ApiConn::checked(&name, &url, &model, tokens).and_then(|c| Ok((c, key_of(&key)?)));
                    match checked {
                        Err(e) => error(e),
                        Ok((conn, key)) => match d.accounts.add_api(conn, &key).await {
                            Ok(id) => CommandResult {
                                account: Some(id),
                                ..result(true)
                            },
                            Err(e) => error(e),
                        },
                    }
                };
                reply(&d, request_id, r);
            }),
            m => return Some(m),
        }
        None
    }

    /// What a session of Claude Code shows of the Cyber Verification Program (SessionInfo.cvp): the setting of the
    /// account it runs with (`account`; none for a session started outside Gasho). Absent unless the setting says it
    /// is in the program; the tier and the status read from a refusal (source "refusal") come with
    /// 4rtofl/Gasho.Epic#1080.
    pub(crate) fn session_cvp(&self, account: Option<&str>) -> Option<SessionCvp> {
        account.filter(|a| self.accounts.cvp(a)).map(|_| SessionCvp {
            enabled: true,
            source: CvpSource::Account,
            tier: None,
        })
    }

    /// Whether the accounts of Antigravity are managed, and an API connection may come from the Gasho server: while
    /// the Beta feature unified-accounts is enabled.
    pub(crate) fn agy_accounts_on(&self) -> bool {
        self.beta_enabled(UNIFIED_ACCOUNTS)
    }

    /// The agent of account.*'s `agent`, when its accounts are managed here.
    fn agent_here(&self, kind: AgentKind) -> Option<Agent> {
        Agent::of(kind).filter(|a| *a != Agent::Antigravity || self.agy_accounts_on())
    }

    /// The account of Antigravity an agy runs with: `account` while it is saved, else the default; "home" while the
    /// accounts of Antigravity are not managed.
    pub(crate) fn agy_account(&self, account: Option<&str>) -> String {
        if !self.agy_accounts_on() {
            return HOME.into();
        }
        account
            .filter(|a| self.accounts.has(Agent::Antigravity, a))
            .map_or_else(|| self.accounts.default_id(Agent::Antigravity), String::from)
    }

    /// What an agy of the account `account` (see agy_account) runs with besides gasho-daemon's environment, its folder
    /// made ready.
    pub(crate) fn agy_env(&self, account: Option<&str>) -> Vec<(String, String)> {
        self.accounts.prepare(Agent::Antigravity, &self.agy_account(account))
    }

    /// Logs Antigravity's account `account` out: its sessions (with `force`) stop their agy, and go on with the default
    /// when used again.
    async fn log_agy_out(self: &Arc<Self>, account: &str) -> CommandResult {
        match self.accounts.logout(Agent::Antigravity, account).await {
            Ok(_) => {
                let to = (account != HOME).then(|| self.accounts.default_id(Agent::Antigravity));
                let stopped = if account == HOME {
                    0
                } else {
                    self.antigravity.move_account(account, to).await
                };
                self.after_login(Agent::Antigravity);
                CommandResult {
                    stopped_turns: (stopped > 0).then_some(Int(stopped as i64)),
                    ..result(true)
                }
            }
            Err(e) => error(e),
        }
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
                Agent::Codex => {
                    spawn(&d, |d| async move { d.refresh_codex().await });
                    Some(0)
                }
                // Each session goes on with its own account: the new ones start with the new default.
                Agent::Antigravity => {
                    spawn(&d, |d| async move { d.refresh_antigravity(true).await });
                    None
                }
            }
        }
    }

    /// Logs Codex's account `account` out while sessions of Codex run in their accounts' app-servers: its app-server
    /// is stopped first, while its folder is there, and its sessions (with `force`) go on with the default.
    async fn log_codex_out(self: &Arc<Self>, account: &str) -> CommandResult {
        let stopped = self.codex.stop_account(account).await;
        // codex-acp's process of the account ends too, while its folder is there (its sessions hibernate).
        let stopped = stopped + self.codex_acp.move_account(account, Some(account.to_string())).await;
        let r = self.accounts.logout(Agent::Codex, account).await;
        // Kept when it could not be logged out.
        let to = match r {
            Ok(_) => self.accounts.default_id(Agent::Codex),
            Err(_) => account.to_string(),
        };
        self.codex.move_account(account, &to).await;
        self.codex_acp.move_account(account, Some(to.clone())).await;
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
            Agent::Antigravity => spawn(self, |d| async move { d.refresh_antigravity(true).await }),
        }
    }

    /// Whether the session `session_id` (one Gasho started, also by an id it had before /clear) runs with an API
    /// connection.
    pub(crate) fn runs_on_api(&self, session_id: &str) -> bool {
        let own = self.managed().find(session_id).and_then(|m| m.account.clone());
        own.is_some_and(|a| self.accounts.is_api(&a))
    }

    /// The models Claude Code offers the account a session of it runs with, once read (model_catalog.rs; the Beta
    /// feature model-catalog).
    pub(crate) fn catalog_of_session(&self, session_id: &str) -> Option<Vec<gasho_protocol::CatalogModel>> {
        self.accounts.catalog(&self.claude_account_of(session_id)?)
    }

    /// The account of Claude Code the session `session_id` (also by an id it had before /clear) runs with: the one it
    /// was started with while that is saved, else the default. One that runs with an API connection, or ran with it
    /// before it was removed from Gasho: that one, so that what runs for it never sends its conversation elsewhere.
    pub(crate) fn claude_account_of(&self, session_id: &str) -> Option<String> {
        let own = self.managed().find(session_id).and_then(|m| m.account.clone());
        let own = own.or_else(|| self.accounts.api_of_conversation(session_id));
        if let Some(api) = own.as_ref().filter(|a| self.accounts.is_api(a)) {
            return Some(api.clone());
        }
        Some(
            own.filter(|a| self.accounts.has(Agent::Claude, a))
                .unwrap_or_else(|| self.accounts.default_id(Agent::Claude)),
        )
    }

    /// The account of Claude Code (of Codex, of Antigravity, for such an `agent`) a session starts with: `asked`
    /// (session.launch, session.fork and session.resume's `account`, of an account it has), else `otherwise` (a fork's
    /// source's, a conversation's last), else the default. Antigravity's is "home" while its accounts are not managed.
    pub(crate) fn account_to_start(
        &self,
        agent: Option<AgentKind>,
        asked: Option<&str>,
        otherwise: Option<String>,
    ) -> Result<String, String> {
        let of = match agent {
            Some(AgentKind::Codex) => Agent::Codex,
            Some(AgentKind::Antigravity) => Agent::Antigravity,
            _ => Agent::Claude,
        };
        let agy_off = of == Agent::Antigravity && !self.agy_accounts_on();
        let Some(asked) = asked else {
            if agy_off {
                return Ok(HOME.into());
            }
            return Ok(otherwise.unwrap_or_else(|| self.accounts.default_id(of)));
        };
        if !matches!(
            agent,
            None | Some(AgentKind::Claude | AgentKind::Codex | AgentKind::Antigravity)
        ) || agy_off
        {
            return Err(NO_PICK_HERE.into());
        }
        if !self.accounts.has(of, asked) {
            return Err(UNKNOWN_ACCOUNT.into());
        }
        Ok(asked.to_string())
    }

    /// What `claude agents` runs with besides gasho-daemon's environment: the account `account` (while saved, else the
    /// default). Every account's folder links to "home"'s sessions, so each lists them all.
    pub(crate) fn claude_list_env(&self, account: Option<&str>) -> Vec<(String, String)> {
        let id = account
            .filter(|a| self.accounts.has(Agent::Claude, a))
            .map_or_else(|| self.accounts.default_id(Agent::Claude), String::from);
        self.accounts.env(Agent::Claude, &id)
    }

    /// Claude Code's sessions (`claude agents --json`), listed with claude_list_env.
    pub(crate) async fn list_claude(&self, account: Option<&str>) -> Result<Vec<AgentRow>, String> {
        list_agents(&self.cfg.claude_bin, &self.claude_list_env(account)).await
    }

    /// The sessions started from Gasho, running or hibernated, that run with Claude Code's account `account`.
    pub(crate) fn sessions_with_account(&self, account: &str) -> Vec<String> {
        self.managed()
            .all()
            .filter(|m| m.account.as_deref() == Some(account))
            .map(|m| m.session_id.clone())
            .collect()
    }
}

impl Daemon {
    /// `gasho-daemon account` from the control socket: adds, lists and removes the API connections. Neither the URL nor
    /// the key is logged or answered.
    pub(crate) async fn on_account_control(self: &Arc<Self>, op: &str, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default();
        match op {
            "account.list" => json!({ "ok": true, "accounts": self.listed_accounts() }),
            "account.add-api" => {
                log!("account.add-api from the control socket");
                let tokens = req.get("contextTokens").and_then(Value::as_u64);
                let checked = ApiConn::checked(s("name"), s("url"), s("model"), tokens)
                    .and_then(|conn| Ok((conn, key_of(s("key"))?)));
                let (conn, key) = match checked {
                    Ok(c) => c,
                    Err(e) => return failure(&e),
                };
                match self.accounts.add_api(conn, &key).await {
                    Ok(id) => {
                        let account = self.listed_accounts().into_iter().find(|a| a["id"] == id.as_str());
                        json!({ "ok": true, "id": id, "active": true, "account": account })
                    }
                    Err(e) => failure(&e),
                }
            }
            "account.remove" => {
                let id = s("id");
                if !self.accounts.is_api(id) {
                    return failure(
                        "その id の API 接続は保存されていません（Claude Code と Codex のアカウントは、Gasho の画面からログアウトします）。",
                    );
                }
                log!("account.remove of {id} from the control socket");
                let in_use = self.sessions_with_account(id);
                if !in_use.is_empty() {
                    let named: Vec<String> = in_use.iter().map(|i| format!("  {}", self.session_label(i))).collect();
                    let sessions: Vec<Value> = in_use
                        .iter()
                        .map(|i| {
                            let name = self.managed().get(i).map(|m| m.name.clone()).unwrap_or_default();
                            json!({ "sessionId": i, "name": name })
                        })
                        .collect();
                    let mut v = failure(&format!(
                        "この API 接続を使っているセッション（休止中も含む）があるため、消せません。\n{}\n先にこれらのセッションを終えてください（gasho-daemon session remove <セッションの id>）。休止中のセッションは、Gasho の画面から別のアカウントを選んで再開すれば、この API 接続から外れます。そのあと、もう一度消してください。",
                        named.join("\n")
                    ));
                    v["inUse"] = json!(sessions);
                    return v;
                }
                match self.accounts.remove_api(id).await {
                    Ok(()) => json!({ "ok": true, "id": id }),
                    Err(e) => failure(&e),
                }
            }
            _ => failure(&format!("unknown op: {op}")),
        }
    }

    /// Claude Code's accounts as `gasho-daemon account list` prints them: the API connections with their models (and
    /// `active`, always true now, for the callers that read it), without their URLs and keys.
    fn listed_accounts(&self) -> Vec<Value> {
        let Some(claude) = self.accounts.machine(true, false, false).claude else {
            return Vec::new();
        };
        claude
            .accounts
            .into_iter()
            .map(|a| {
                let conn = self.accounts.api(&a.id);
                let mut v = serde_json::to_value(a).unwrap_or_default();
                if let Some(conn) = conn {
                    if let Some(n) = conn.context_tokens {
                        v["api"]["contextTokens"] = json!(n);
                    }
                    v["active"] = json!(true);
                }
                v
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gasho_protocol::{AgentStatus, HubToDaemon};

    use super::super::trial::tests::{last_of, make};
    use crate::accounts::{Accounts, AccountsOptions};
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

    // 4rtofl/Gasho.Epic#715
    #[tokio::test]
    async fn the_capabilities_tell_an_api_connection_by_its_name_and_model() {
        const KEY: &str = "sk-gasho-test-key-not-real";
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.state.lock().unwrap().claude = Some(ClaudeInfo {
            status: AgentStatus::Available,
            subscription_type: None,
            version: None,
        });
        let conn = crate::accounts::ApiConn::checked("Local", "https://api.example.com", "qwen", Some(32768)).unwrap();
        let id = d.accounts.add_api(conn, KEY).await.unwrap();
        d.emit_capabilities();
        let accounts = last_of(&mut sent, "capabilities")["accounts"]["claude"]["accounts"].clone();
        assert_eq!(accounts[0]["id"], "home");
        assert_eq!(
            accounts[1],
            serde_json::json!({ "id": id, "status": "available", "default": false,
                "api": { "name": "Local", "model": "qwen" } })
        );
        let text = accounts.to_string();
        assert!(!text.contains(KEY) && !text.contains("api.example.com"), "{text}");
    }

    /// The command.result of `request_id`, as sent.
    async fn result_of(sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>, request_id: &str) -> serde_json::Value {
        loop {
            let m: serde_json::Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "command.result" && m["requestId"] == request_id {
                break m["result"].clone();
            }
        }
    }

    // 4rtofl/Gasho.Daemon#231
    #[tokio::test]
    async fn an_api_connection_sent_from_gasho_is_added_and_its_key_is_in_neither_a_result_the_capabilities_nor_the_log()
     {
        const KEY: &str = "sk-gasho-from-the-screen-not-real-5d1f";
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.state.lock().unwrap().claude = Some(ClaudeInfo {
            status: AgentStatus::Available,
            subscription_type: None,
            version: None,
        });
        let add = |request_id: &str, url: &str| HubToDaemon::AccountApiAdd {
            request_id: request_id.into(),
            name: "Local".into(),
            url: url.into(),
            model: "qwen".into(),
            context_tokens: Some(gasho_protocol::Int(32768)),
            key: KEY.into(),
        };
        // Not while unified-accounts is disabled.
        d.on_hub_message(add("off", "https://api.example.com/v1"));
        let off = result_of(&mut sent, "off").await;
        assert_eq!(off["ok"], false, "{off}");

        d.enable_beta(&[super::super::beta::UNIFIED_ACCOUNTS]);
        // What `gasho-daemon account add-api` refuses is refused, without saying the URL or the key.
        d.on_hub_message(add("bad", "http://api.example.com/v1"));
        let bad = result_of(&mut sent, "bad").await;
        assert_eq!(bad["ok"], false, "{bad}");
        d.on_hub_message(add("ok", "https://api.example.com/v1"));
        let ok = result_of(&mut sent, "ok").await;
        assert_eq!(ok["ok"], true, "{ok}");
        let id = ok["account"].as_str().unwrap().to_string();
        assert!(crate::accounts::is_account_id(&id), "{ok}");
        // The key is kept in its own file, readable by its owner only.
        let key_file = dir.path().join("accounts/api-keys").join(&id);
        assert_eq!(std::fs::read_to_string(&key_file).unwrap(), format!("{KEY}\n"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        d.emit_capabilities();
        let caps = last_of(&mut sent, "capabilities");
        assert_eq!(caps["canAddApiAccount"], true, "{caps}");
        let added = caps["accounts"]["claude"]["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id.as_str())
            .cloned()
            .unwrap();
        assert_eq!(added["api"], serde_json::json!({ "name": "Local", "model": "qwen" }));
        for told in [off.to_string(), bad.to_string(), ok.to_string(), caps.to_string()] {
            assert!(!told.contains(KEY) && !told.contains("api.example.com"), "{told}");
        }
        let logged = crate::util::LOGGED.lock().unwrap().join("\n");
        assert!(logged.contains("account.api.add from the Gasho server"), "{logged}");
        assert!(!logged.contains(KEY), "{logged}");
    }

    // 4rtofl/Gasho.Epic#1122
    #[tokio::test]
    async fn the_machine_s_claude_code_plan_is_the_name_home_s_claude_json_shows_and_pro_is_pro_whatever_it_shows() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Claude Code logged in to "home", on the plan in the file `plan`: "max", which it says of Ultra as well.
        let claude = root.join("claude");
        std::fs::write(
            &claude,
            format!(
                r#"#!/bin/sh
case "$1 $2" in
"--version ") echo '2.1.353 (Claude Code)';;
"auth status") printf '{{"loggedIn":true,"email":"home@example.com","subscriptionType":"%s"}}\n' "$(cat '{plan}')";;
esac
"#,
                plan = root.join("plan").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let claude = claude.to_string_lossy().into_owned();
        std::fs::write(root.join("plan"), "max").unwrap();
        std::fs::write(
            root.join(".claude.json"),
            r#"{"oauthAccount":{"planDisplayName":"Ultra"}}"#,
        )
        .unwrap();
        let (d, mut sent) = make(root);
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.claude_bin = claude.clone();
        d.accounts = Accounts::load(AccountsOptions {
            state_dir: root.to_path_buf(),
            claude_home: root.join("claude-dir"),
            claude_json: root.join(".claude.json"),
            codex_home: None,
            agy_home: root.join("agy-home"),
            claude_bin: claude,
            codex_bin: "/nonexistent/gasho-test-codex".into(),
            agy_bin: "/nonexistent/gasho-test-agy".into(),
            codex_acp: None,
            changed: Arc::new(|| {}),
        });
        let d = Arc::new(d);
        d.refresh_claude().await;
        let caps = last_of(&mut sent, "capabilities");
        assert_eq!(caps["claudeSubscriptionType"], "ultra", "{caps}");
        assert_eq!(caps["accounts"]["claude"]["accounts"][0]["plan"], "ultra", "{caps}");
        // Pro is "pro" whatever .claude.json shows: Fable is offered by it.
        std::fs::write(root.join("plan"), "pro").unwrap();
        d.refresh_claude().await;
        let caps = last_of(&mut sent, "capabilities");
        assert_eq!(caps["claudeSubscriptionType"], "pro", "{caps}");
        assert_eq!(caps["accounts"]["claude"]["accounts"][0]["plan"], "pro", "{caps}");
    }
}
