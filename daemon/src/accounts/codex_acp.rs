// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's accounts over codex-acp (4rtofl/Gasho.Daemon#349): while the setting codex-acp is on and codex-acp is found,
// an account's login, logout, state and usage limits are read with a process of codex-acp of its own, started for the
// account's CODEX_HOME and ended once done, as they are with Codex's app-server on stdio otherwise (stdio_rpc.rs).
// codex-acp runs Codex's own login (chat-gpt-device-code): it gives the page and the one-time code in a URL elicitation
// (docs/authentication.md), which Gasho shows as it shows Codex's now. Gasho never reads Codex's credentials: what it
// tells of an account is what auth/status says (its email address, and its plan in its label).
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::AccountState;
use crate::acp_rpc::{AcpRpc, Handler, Incoming, RpcError};
use crate::log;

/// Starts a process of codex-acp with an account's environment, connected to a handler: None while the setting
/// codex-acp is off or codex-acp is not found (Codex's app-server is used then).
pub type CodexAcpStart = Arc<dyn Fn(&[(String, String)], Handler) -> Option<Result<Arc<AcpRpc>, String>> + Send + Sync>;

/// How long codex-acp may take to start and answer initialize.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How long auth/status_update is waited for once auth/status said "unknown" (its check took more than 100 ms).
#[cfg(not(test))]
const STATUS_WAIT: Duration = Duration::from_secs(10);
#[cfg(test)]
const STATUS_WAIT: Duration = Duration::from_millis(500);

/// What precedes the code in codex-acp's message of a device-code login ("Sign in to ChatGPT and enter this code:
/// ABCD-1234", its CodexAcpClient.authenticateWithChatGptDeviceCode).
const CODE_AFTER: &str = "code:";

/// What codex-acp's auth/status (or auth/status_update) says of the login of its account: logged in with a ChatGPT
/// account (its email address, and its plan, which the label names: "ChatGPT Plus" is "plus"), with an API key or a
/// gateway (neither), not logged in, or None when it cannot tell yet ("unknown").
pub fn codex_acp_state_of(status: &Value) -> Option<AccountState> {
    use gasho_protocol::AgentStatus;
    match status.get("state").and_then(Value::as_str)? {
        "authenticated" => {
            let account = status.get("accounts").and_then(Value::as_array).and_then(|a| {
                a.iter()
                    .find(|a| a.get("active").and_then(Value::as_bool) == Some(true))
                    .or_else(|| a.first())
            });
            let plan = account
                .and_then(|a| a.get("label"))
                .and_then(Value::as_str)
                .and_then(|l| l.strip_prefix("ChatGPT "))
                .map(str::to_lowercase);
            Some(AccountState {
                status: AgentStatus::Available,
                email: super::email_of(account.and_then(|a| a.get("email")).and_then(Value::as_str)),
                plan: super::plan_of(plan.as_deref()),
            })
        }
        "not_required" => Some(AccountState {
            status: AgentStatus::Available,
            email: None,
            plan: None,
        }),
        "unauthenticated" => Some(AccountState {
            status: AgentStatus::LoginRequired,
            email: None,
            plan: None,
        }),
        _ => None,
    }
}

/// The clientCapabilities codex-acp is given here: Codex's (antigravity::hello), and URL elicitations, which its
/// device-code login needs. Only these processes take them: the sessions' are not changed.
fn hello(version: &str) -> Value {
    let mut h = crate::antigravity::hello(&crate::codex_acp::CODEX, version);
    h["clientCapabilities"]["elicitation"]["url"] = json!({});
    h
}

/// A process of codex-acp of one account, initialized, with what it says.
pub struct Conn {
    pub rpc: Arc<AcpRpc>,
    heard: Mutex<mpsc::UnboundedReceiver<Incoming>>,
}

impl Conn {
    /// Starts codex-acp with `env` (the account's), and initializes it: None when it is not to be used.
    pub async fn open(start: &CodexAcpStart, env: &[(String, String)], version: &str) -> Option<Result<Conn, String>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let handler: Handler = Arc::new(move |rpc: &Arc<AcpRpc>, m: Incoming| {
            // A request of codex-acp's that is no URL elicitation is not answered here.
            if let Incoming::Request { id, method, .. } = &m
                && method != "elicitation/create"
            {
                rpc.respond_error(id, -32601, "Method not found");
                return;
            }
            let _ = tx.send(m);
        });
        let rpc = match start(env, handler)? {
            Ok(rpc) => rpc,
            Err(e) => return Some(Err(e)),
        };
        if let Err(e) = rpc.request("initialize", hello(version), Some(START_TIMEOUT)).await {
            rpc.close();
            return Some(Err(e.to_string()));
        }
        Some(Ok(Conn {
            rpc,
            heard: Mutex::new(rx),
        }))
    }

    /// What it says next, `wait` at most; None once it ended.
    async fn next(&self, wait: Duration) -> Option<Option<Incoming>> {
        match tokio::time::timeout(wait, self.heard.lock().await.recv()).await {
            Ok(Some(Incoming::Closed) | None) => Some(None),
            Ok(Some(m)) => Some(Some(m)),
            Err(_) => None,
        }
    }

    /// The state of the account's login (auth/status): when it says "unknown", the state auth/status_update tells,
    /// STATUS_WAIT at most. None when it tells none in time.
    pub async fn state(&self, timeout: Duration) -> Result<Option<AccountState>, String> {
        let status = self
            .rpc
            .request("auth/status", json!({}), Some(timeout))
            .await
            .map_err(|e| e.to_string())?;
        if let Some(st) = codex_acp_state_of(&status) {
            return Ok(Some(st));
        }
        let end = tokio::time::Instant::now() + STATUS_WAIT;
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            match self.next(left).await {
                Some(Some(Incoming::Notification { method, params })) if method == "auth/status_update" => {
                    if let Some(st) = codex_acp_state_of(&Value::Object(params)) {
                        return Ok(Some(st));
                    }
                }
                Some(Some(_)) => {}
                Some(None) | None => return Ok(None),
            }
        }
    }

    pub fn close(&self) {
        self.rpc.close();
    }
}

/// A device-code login under way in a process of codex-acp: its authenticate waits for the person.
pub struct Login {
    pub conn: Conn,
    /// The answer to authenticate: {} once logged in.
    pub answered: oneshot::Receiver<Result<Value, RpcError>>,
    /// Gives the login up: codex-acp is told ($/cancel_request).
    pub cancel: oneshot::Sender<()>,
}

/// Starts a device-code login (authenticate with chat-gpt-device-code) on `conn`, and waits `wait` at most for the
/// page and the code to show: (the page, the code, the login).
pub async fn start_login(conn: Conn, wait: Duration, timeout: Duration) -> Result<(String, String, Login), String> {
    let (cancel, cancelled) = oneshot::channel();
    let (answer, mut answered) = oneshot::channel();
    {
        let rpc = conn.rpc.clone();
        tokio::spawn(async move {
            let r = rpc
                .request_cancellable(
                    "authenticate",
                    json!({ "methodId": "chat-gpt-device-code" }),
                    cancelled,
                    timeout,
                )
                .await;
            let _ = answer.send(r);
        });
    }
    let end = tokio::time::Instant::now() + wait;
    let fail = |conn: &Conn, why: String| {
        conn.close();
        Err(why)
    };
    loop {
        let left = end.saturating_duration_since(tokio::time::Instant::now());
        tokio::select! {
            r = &mut answered => {
                let why = match r {
                    Ok(Ok(_)) => "codex-acp said it was logged in already".to_string(),
                    Ok(Err(e)) => e.logged_as(super::redacted(&e.to_string())),
                    Err(_) => "codex-acp ended".to_string(),
                };
                log!("codex-acp gave no device code {why}");
                return fail(&conn, "Codex がログインの URL を出しませんでした。".into());
            }
            m = conn.next(left) => match m {
                Some(Some(Incoming::Request { id, method, params })) if method == "elicitation/create" => {
                    let url = params.get("url").and_then(Value::as_str).filter(|u| u.starts_with("https://"));
                    let code = params
                        .get("message")
                        .and_then(Value::as_str)
                        .and_then(|m| m.rsplit_once(CODE_AFTER))
                        .map(|(_, c)| c.trim().to_string())
                        .filter(|c| !c.is_empty() && c.len() <= 64 && !c.chars().any(char::is_whitespace));
                    let mode = params.get("mode").and_then(Value::as_str);
                    match (mode, url, code) {
                        (Some("url"), Some(url), Some(code)) => {
                            // The page is shown to the person, as codex-acp asks.
                            conn.rpc.respond(&id, json!({ "action": "accept" }));
                            let url = url.to_string();
                            return Ok((url, code, Login { conn, answered, cancel }));
                        }
                        _ => {
                            conn.rpc.respond(&id, json!({ "action": "decline" }));
                            log!("codex-acp asked for an elicitation that is no device code");
                        }
                    }
                }
                Some(Some(_)) => {}
                Some(None) => return fail(&conn, "Codex のログインが途中で終わりました。".into()),
                None => return fail(&conn, "Codex がログインの URL を出しませんでした。".into()),
            },
        }
    }
}
