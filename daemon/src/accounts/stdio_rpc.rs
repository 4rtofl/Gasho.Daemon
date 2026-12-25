// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's app-server on stdio (`codex app-server`), started for one account's CODEX_HOME to read its account and to log
// it in, apart from the app-server the sessions of Codex are threads of: JSON-RPC, a message a line.
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};

/// How long the app-server may take to start and answer initialize.
const START_TIMEOUT: Duration = Duration::from_secs(20);

type Waiting = HashMap<u64, oneshot::Sender<Result<Value, String>>>;

pub struct StdioRpc {
    child: tokio::sync::Mutex<Child>,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    waiting: Arc<Mutex<Waiting>>,
    next: AtomicU64,
    notifications: tokio::sync::Mutex<mpsc::UnboundedReceiver<(String, Value)>>,
}

impl StdioRpc {
    /// Starts `bin app-server` with `env` alone, and introduces this client.
    pub async fn spawn(bin: &str, env: &[(String, String)]) -> Result<StdioRpc, String> {
        StdioRpc::spawn_with(bin, env, Value::Null).await
    }

    /// `spawn`, telling the app-server the `capabilities` of this client.
    pub async fn spawn_with(bin: &str, env: &[(String, String)], capabilities: Value) -> Result<StdioRpc, String> {
        let mut c = Command::new(bin);
        c.arg("app-server")
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        let mut child = c.spawn().map_err(|e| format!("{bin} app-server: {e}"))?;
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take().ok_or("no stdin")?));
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let waiting: Arc<Mutex<Waiting>> = Arc::default();
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let (waiting, stdin) = (waiting.clone(), stdin.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    let method = v.get("method").and_then(Value::as_str).map(str::to_string);
                    match (v.get("id"), method) {
                        // A request of the app-server: nothing here answers one.
                        (Some(id), Some(_)) => {
                            let answer = json!({ "id": id, "error": { "code": -32601, "message": "not supported" } });
                            let mut w = stdin.lock().await;
                            let _ = w.write_all(format!("{answer}\n").as_bytes()).await;
                        }
                        (None, Some(method)) => {
                            let _ = tx.send((method, v.get("params").cloned().unwrap_or(Value::Null)));
                        }
                        (Some(id), None) => {
                            let Some(id) = id.as_u64() else { continue };
                            let Some(w) = waiting.lock().unwrap().remove(&id) else {
                                continue;
                            };
                            let r = match v.get("error") {
                                Some(e) => Err(e.get("message").and_then(Value::as_str).unwrap_or("error").to_string()),
                                None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = w.send(r);
                        }
                        (None, None) => {}
                    }
                }
                // Those still waiting are told it ended.
                waiting.lock().unwrap().clear();
            });
        }
        let rpc = StdioRpc {
            child: tokio::sync::Mutex::new(child),
            stdin,
            waiting,
            next: AtomicU64::new(1),
            notifications: tokio::sync::Mutex::new(rx),
        };
        let hello = json!({
            "clientInfo": { "name": "gasho_daemon", "title": "Gasho", "version": crate::daemon::DAEMON_VERSION },
            "capabilities": capabilities,
        });
        if let Err(e) = rpc.request("initialize", hello, START_TIMEOUT).await {
            rpc.close().await;
            return Err(e);
        }
        rpc.send(&json!({ "method": "initialized" })).await?;
        Ok(rpc)
    }

    async fn send(&self, v: &Value) -> Result<(), String> {
        let mut w = self.stdin.lock().await;
        w.write_all(format!("{v}\n").as_bytes())
            .await
            .map_err(|e| format!("Codex's app-server: {e}"))
    }

    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, tx);
        self.send(&json!({ "id": id, "method": method, "params": params }))
            .await?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(format!("Codex's app-server ended before answering {method}")),
            Err(_) => {
                self.waiting.lock().unwrap().remove(&id);
                Err(format!("Codex's app-server did not answer {method}"))
            }
        }
    }

    /// The next thing the app-server says on its own; none once it ended.
    pub async fn notification(&self) -> Option<(String, Value)> {
        self.notifications.lock().await.recv().await
    }

    /// Stops the app-server, and what it started (its group).
    pub async fn close(&self) {
        let mut child = self.child.lock().await;
        if let Some(pid) = child.id() {
            // SAFETY: kill(2) of our child's group; it only sends a signal.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}
