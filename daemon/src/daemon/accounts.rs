// What the Gasho server asks of the accounts (4rtofl/Gasho.Daemon#132): logging in, typing Claude Code's code, giving a
// login up, logging out and switching the default. The accounts themselves are accounts.rs's; here the daemon follows a
// change of the default: Codex's app-server starts again with the new one.
//
// While the Beta feature session-accounts is enabled, each session of Claude Code runs with an account of its own
// (4rtofl/Gasho.Epic#498): the one it was started with (ManagedSession::account), which what runs for it uses too.
// While codex-account-servers is, so does each session of Codex (4rtofl/Gasho.Epic#499), in the app-server of its
// account (codex_sessions.rs): switching the default then starts nothing again.
//
// While api-accounts is enabled too, an account of Claude Code may be an API connection (4rtofl/Gasho.Epic#715),
// which `gasho-daemon account` adds and removes through the control socket. A session that runs with one keeps it
// whatever the Beta features: what runs for it reaches the same API, and it never goes on with another account.
use std::sync::Arc;

use gasho_protocol::{AgentKind, CommandResult, DaemonToHub, HubToDaemon, Int};
use serde_json::{Value, json};

use super::beta::{API_ACCOUNTS, CODEX_ACCOUNT_SERVERS, SESSION_ACCOUNTS};
use super::{Daemon, spawn};
use crate::accounts::{Agent, ApiConn, key_of};
use crate::control::failure;
use crate::launch::{error, result};
use crate::log;
use crate::sessions::{AgentRow, list_agents};

const NO_AGENT: &str = "この種類のエージェントのアカウントは扱えません。";
const NO_PICK: &str = "この gasho-daemon では、セッションのアカウントを選べません（Beta 機能 session-accounts が有効なときだけ選べます）。";
const NO_PICK_CODEX: &str = "この gasho-daemon では、Codex のセッションのアカウントを選べません（Beta 機能 codex-account-servers が有効なときだけ選べます）。";
const NO_PICK_HERE: &str = "このエージェントのセッションでは、アカウントを選べません。";
const UNKNOWN_ACCOUNT: &str = "そのアカウントは、この working server に保存されていません。";
const IN_USE: &str = "このアカウントを使っているセッションがあります。";
/// A session asked to start, wake or fork with an API connection while api-accounts is not enabled.
const API_OFF: &str = "API 接続は、Beta 機能 api-accounts と session-accounts が有効なときだけ使えます。";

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
                    // An API connection refuses to be logged out (accounts.rs) before it is looked at.
                    Some(Agent::Claude) if force != Some(true) && !d.accounts.is_api(&account) => {
                        d.sessions_with_account(&account)
                    }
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

    /// Whether sessions of Claude Code may start with an API connection (the Beta features api-accounts and
    /// session-accounts).
    pub(crate) fn api_accounts_on(&self) -> bool {
        self.beta_enabled(API_ACCOUNTS) && self.picks_accounts()
    }

    /// Whether the session `session_id` (one Gasho started, also by an id it had before /clear) runs with an API
    /// connection.
    pub(crate) fn runs_on_api(&self, session_id: &str) -> bool {
        let own = self.managed().find(session_id).and_then(|m| m.account.clone());
        own.is_some_and(|a| self.accounts.is_api(&a))
    }

    /// Whether sessions of Codex pick their accounts, each account in use having an app-server of its own (the Beta
    /// feature codex-account-servers).
    pub(crate) fn codex_picks_accounts(&self) -> bool {
        self.beta_enabled(CODEX_ACCOUNT_SERVERS)
    }

    /// The account of Claude Code the session `session_id` (also by an id it had before /clear) runs with, while
    /// sessions pick their accounts: the one it was started with while that is saved, else the default. None while they
    /// do not: what runs for it goes on as before (with the default account, or gasho-daemon's own environment).
    /// One that runs with an API connection, or ran with it before it was removed from Gasho: that one, whatever the Beta
    /// features, so that what runs for it never sends its conversation elsewhere.
    pub(crate) fn claude_account_of(&self, session_id: &str) -> Option<String> {
        let own = self.managed().find(session_id).and_then(|m| m.account.clone());
        let own = own.or_else(|| self.accounts.api_of_conversation(session_id));
        if let Some(api) = own.as_ref().filter(|a| self.accounts.is_api(a)) {
            return Some(api.clone());
        }
        if !self.picks_accounts() {
            return None;
        }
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
        // Never the default in place of an API connection.
        let api_off = |id: &str| !codex && self.accounts.is_api(id) && !self.api_accounts_on();
        let Some(asked) = asked else {
            let id = otherwise.unwrap_or_else(|| self.accounts.default_id(of));
            return if api_off(&id) { Err(API_OFF.into()) } else { Ok(id) };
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
        if api_off(asked) {
            return Err(API_OFF.into());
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
    /// sessions pick their accounts; with an API connection, always.
    pub(crate) fn sessions_with_account(&self, account: &str) -> Vec<String> {
        if !self.picks_accounts() && !self.accounts.is_api(account) {
            return Vec::new();
        }
        self.managed()
            .all()
            .filter(|m| m.account.as_deref() == Some(account))
            .map(|m| m.session_id.clone())
            .collect()
    }
}

impl Daemon {
    /// `gasho-daemon account` from the control socket: adds, lists and removes the API connections, whatever the Beta
    /// features (an API key saved stays to be seen and removed); they are used only while api-accounts is enabled.
    /// Neither the URL nor the key is logged or answered.
    pub(crate) async fn on_account_control(self: &Arc<Self>, op: &str, req: &Value) -> Value {
        let s = |k: &str| req.get(k).and_then(Value::as_str).unwrap_or_default();
        let active = self.api_accounts_on();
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
                        json!({ "ok": true, "id": id, "active": active, "account": account })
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

    /// Claude Code's accounts as `gasho-daemon account list` prints them: the API connections with their models and
    /// whether they are used now (`active`), without their URLs and keys.
    fn listed_accounts(&self) -> Vec<Value> {
        let active = self.api_accounts_on();
        let Some(claude) = self.accounts.machine(true, false, true).claude else {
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
                    v["active"] = json!(active);
                }
                v
            })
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

    // 4rtofl/Gasho.Epic#715
    #[tokio::test]
    async fn the_capabilities_tell_an_api_connection_by_its_name_and_model_only_while_api_accounts_is_enabled() {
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
        let mut told = |enabled: &[&str]| {
            d.on_hub_message(HubToDaemon::Beta {
                enabled: enabled.iter().map(|e| e.to_string()).collect(),
            });
            d.emit_capabilities();
            last_of(&mut sent, "capabilities")["accounts"]["claude"]["accounts"].clone()
        };
        for off in [&[][..], &["api-accounts"], &["session-accounts"]] {
            let accounts = told(off);
            assert_eq!(accounts.as_array().unwrap().len(), 1, "{off:?} {accounts}");
            assert_eq!(accounts[0]["id"], "home");
        }
        let accounts = told(&["api-accounts", "session-accounts"]);
        assert_eq!(
            accounts[1],
            serde_json::json!({ "id": id, "status": "available", "default": false,
                "api": { "name": "Local", "model": "qwen" } })
        );
        let text = accounts.to_string();
        assert!(!text.contains(KEY) && !text.contains("api.example.com"), "{text}");
    }
}
