// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A connection to an agent of the Agent Client Protocol (ACP v1): JSON-RPC 2.0, one message per line, over the standard
// input and output of the agent's process. Antigravity CLI's `agy acp` is the one Gasho runs (antigravity.rs). The
// agent asks things of the client too (a permission, a question): such a request's id is the agent's own (a string
// for agy), never mixed with the numbers of the requests sent here.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

pub use crate::codex_rpc::RpcError;
use crate::log;

/// How long the process may take to end once its input is closed, before it is killed: agy ends in less than a second.
const END_WAIT: Duration = Duration::from_secs(3);

/// What the agent says on its own.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Notification {
        method: String,
        params: Map<String, Value>,
    },
    /// A request, to answer with `respond` or `respond_error`.
    Request {
        id: Value,
        method: String,
        params: Map<String, Value>,
    },
    /// The connection ended (the process ended, or its output closed).
    Closed,
}

/// Hears what the agent says, on the connection it says it on.
pub type Handler = Arc<dyn Fn(&Arc<AcpRpc>, Incoming) + Send + Sync>;

type Waiting = oneshot::Sender<Result<Value, RpcError>>;

pub struct AcpRpc {
    /// To the task that writes; taken away when the connection is closed, which closes the agent's input.
    out: Mutex<Option<mpsc::UnboundedSender<String>>>,
    waiting: Mutex<HashMap<u64, Waiting>>,
    next_id: AtomicU64,
    ended: AtomicBool,
    /// The agent's name, as the errors say it ("Antigravity").
    name: &'static str,
}

impl AcpRpc {
    /// Starts `bin args…` in `cwd` with `env` only, and speaks ACP over its standard input and output. What it writes
    /// on its standard error is not read: agy logs there, also what does not matter (a warning that it has not read its
    /// login yet). The process ends when the connection is closed (its input closes), or is killed after END_WAIT.
    pub fn spawn(
        name: &'static str,
        bin: &str,
        args: &[&str],
        cwd: &str,
        env: &[(String, String)],
        handler: Handler,
    ) -> Result<Arc<AcpRpc>, String> {
        let mut command = tokio::process::Command::new(bin);
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{bin} が見つかりません。")
            } else {
                format!("{bin} を起動できませんでした：{e}")
            }
        })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(format!("{bin} の入出力を開けませんでした。"));
        };
        let (closed_tx, closed_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            // The input is closed (or the output ended): it ends by itself, or is killed.
            let _ = closed_rx.await;
            match tokio::time::timeout(END_WAIT, child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    log!("the agent's process did not end once its input was closed; killing it");
                    let _ = child.kill().await;
                }
            }
        });
        Ok(Self::over_until(name, stdout, stdin, handler, Some(closed_tx)))
    }

    /// Speaks ACP over `read` and `write` (the tests' stand-in, in this process).
    #[cfg(test)]
    pub fn over<R, W>(read: R, write: W, handler: Handler) -> Arc<AcpRpc>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::over_until("Antigravity", read, write, handler, None)
    }

    fn over_until<R, W>(
        name: &'static str,
        read: R,
        mut write: W,
        handler: Handler,
        ended: Option<oneshot::Sender<()>>,
    ) -> Arc<AcpRpc>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let rpc = Arc::new(AcpRpc {
            out: Mutex::new(Some(tx)),
            waiting: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            ended: AtomicBool::new(false),
            name,
        });
        // Writes until the connection is closed; then the agent's input closes.
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
                    break;
                }
            }
            let _ = write.shutdown().await;
            drop(write);
            if let Some(e) = ended {
                let _ = e.send(());
            }
        });
        {
            let rpc = rpc.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    rpc.on_line(&line, &handler);
                }
                rpc.on_close(&handler);
            });
        }
        rpc
    }

    pub fn open(&self) -> bool {
        !self.ended.load(Ordering::SeqCst) && self.out.lock().unwrap().is_some()
    }

    /// Sends a request: its id, and where its answer comes.
    fn begin(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, RpcError>>), RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            // Under the lock close() takes `waiting` with: closed before, it is not added; closed after, close() tells it.
            let mut waiting = self.waiting.lock().unwrap();
            if !self.open() {
                return Err(RpcError::Closed(self.closed()));
            }
            waiting.insert(id, tx);
        }
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        Ok((id, rx))
    }

    /// Sends a request that waits for the person (codex-acp's authenticate), until `cancel` fires: the agent is then
    /// told to give it up (`$/cancel_request`, ACP's), and its answer is waited for `after` at most.
    pub async fn request_cancellable(
        &self,
        method: &str,
        params: Value,
        cancel: oneshot::Receiver<()>,
        after: Duration,
    ) -> Result<Value, RpcError> {
        let (id, mut rx) = self.begin(method, params)?;
        // A `cancel` let go of without firing cancels nothing.
        let answer = tokio::select! {
            a = &mut rx => a,
            Ok(()) = cancel => {
                self.notify("$/cancel_request", json!({ "requestId": id }));
                match tokio::time::timeout(after, rx).await {
                    Ok(a) => a,
                    Err(_) => {
                        self.waiting.lock().unwrap().remove(&id);
                        return Err(RpcError::Other(format!("{} が {method} の取り消しに答えませんでした。", self.name)));
                    }
                }
            }
        };
        answer.unwrap_or_else(|_| Err(RpcError::Closed(self.closed())))
    }

    /// Sends a request; waits for its answer `timeout` at most (forever without one: a turn takes as long as it takes).
    pub async fn request(&self, method: &str, params: Value, timeout: Option<Duration>) -> Result<Value, RpcError> {
        let (id, rx) = self.begin(method, params)?;
        let answer = match timeout {
            Some(t) => match tokio::time::timeout(t, rx).await {
                Ok(a) => a,
                Err(_) => {
                    self.waiting.lock().unwrap().remove(&id);
                    return Err(RpcError::Other(format!(
                        "{} が {method} に答えませんでした。",
                        self.name
                    )));
                }
            },
            None => rx.await,
        };
        answer.unwrap_or_else(|_| Err(RpcError::Closed(self.closed())))
    }

    fn closed(&self) -> String {
        format!("{} との接続が切れました。", self.name)
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    }

    /// Closes the agent's input, which ends `agy acp`; what waits for an answer is told the connection ended. (A task
    /// reading its output keeps the connection: it ends only once closed.)
    pub fn close(&self) {
        self.out.lock().unwrap().take();
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap());
        for (_, w) in waiting {
            let _ = w.send(Err(RpcError::Closed(self.closed())));
        }
    }

    fn send(&self, message: Value) {
        if let Some(out) = self.out.lock().unwrap().as_ref() {
            let _ = out.send(format!("{message}\n"));
        }
    }

    fn on_line(self: &Arc<Self>, line: &str, handler: &Handler) {
        // A line that is not a message of JSON-RPC is left out: nothing else is to be written there.
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(line) else {
            if !line.trim().is_empty() {
                log!("the agent wrote a line that is not JSON-RPC");
            }
            return;
        };
        let params = match m.get("params") {
            Some(Value::Object(p)) => p.clone(),
            _ => Map::new(),
        };
        if let Some(method) = m.get("method").and_then(Value::as_str) {
            let method = method.to_string();
            let incoming = match m.get("id").filter(|id| !id.is_null()) {
                Some(id) => Incoming::Request {
                    id: id.clone(),
                    method,
                    params,
                },
                None => Incoming::Notification { method, params },
            };
            handler(self, incoming);
            return;
        }
        let Some(id) = m.get("id").and_then(Value::as_u64) else {
            return;
        };
        let Some(w) = self.waiting.lock().unwrap().remove(&id) else {
            return;
        };
        let answer = match m.get("error").filter(|e| e.is_object()) {
            Some(e) => Err(RpcError::Failed {
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("{} がエラーを返しました。", self.name), String::from),
                code: e.get("code").and_then(Value::as_i64),
            }),
            None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = w.send(answer);
    }

    fn on_close(self: &Arc<Self>, handler: &Handler) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        self.close();
        handler(self, Incoming::Closed);
    }
}

/// Closes a connection when dropped, unless kept: a request given up on (its future dropped) does not leave the agent's
/// process running.
pub struct CloseOnDrop(Option<Arc<AcpRpc>>);

impl CloseOnDrop {
    pub fn new(rpc: &Arc<AcpRpc>) -> CloseOnDrop {
        CloseOnDrop(Some(rpc.clone()))
    }

    /// Keeps the connection open.
    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if let Some(rpc) = self.0.take() {
            rpc.close();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
