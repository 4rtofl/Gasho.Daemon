// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A connection to Codex's app-server (codex-rpc.ts): JSON-RPC over a WebSocket on its Unix socket.
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gasho_os::unix_socket::UnixStream;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::util::{aside, at_stage, filed};

/// How long a request may take; starting a thread loads its settings and plugins.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a request got no result.
#[derive(Clone, Debug, PartialEq)]
pub enum RpcError {
    /// The connection ended before the answer came: nothing says whether the request was carried out.
    Closed(String),
    /// What the app-server answered the request with, as an error.
    Failed {
        message: String,
        code: Option<i64>,
        data: Option<Value>,
    },
    /// It could not be asked, or no answer came in time.
    Other(String),
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RpcError::Closed(m) | RpcError::Other(m) | RpcError::Failed { message: m, .. } => f.write_str(m),
        }
    }
}

impl RpcError {
    /// It, in a line of the log. What the agent answered may say anything it was given, so the files of the log have its
    /// code; the other errors are gasho-daemon's own.
    pub fn logged(&self) -> String {
        self.logged_as(self)
    }

    /// `logged`, with `text` for its message.
    pub fn logged_as(&self, text: impl fmt::Display) -> String {
        match self {
            RpcError::Failed { code, .. } => {
                let code = code.map(|c| filed(format!(" (code {c})"))).unwrap_or_default();
                format!("{}{code}", aside(text))
            }
            RpcError::Closed(_) | RpcError::Other(_) => text.to_string(),
        }
    }

    /// `logged`, with what was asked of the agent in the files of the log.
    pub fn at(&self, method: &str) -> String {
        at_stage(method, self.logged())
    }
}

/// What the app-server says on its own.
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
    /// The connection ended.
    Closed,
}

/// Hears what the app-server says, on the connection it says it on.
pub type Handler = Arc<dyn Fn(&Arc<CodexRpc>, Incoming) + Send + Sync>;

type Waiting = oneshot::Sender<Result<Value, RpcError>>;

pub struct CodexRpc {
    /// To the task that writes; taken away when the connection ends.
    out: Mutex<Option<mpsc::UnboundedSender<Message>>>,
    waiting: Mutex<HashMap<u64, Waiting>>,
    next_id: AtomicU64,
    ended: AtomicBool,
    closing: AtomicBool,
}

/// A request under way: no longer waited for once this is dropped, as where it took too long or was given up on.
struct Waits<'a> {
    rpc: &'a CodexRpc,
    id: u64,
    answered: bool,
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        if !self.answered
            && let Ok(mut waiting) = self.rpc.waiting.lock()
        {
            waiting.remove(&self.id);
        }
    }
}

/// The longest path of a Unix socket that can be connected to (sun_path, less its terminating NUL).
const SOCKET_PATH_MAX: usize = 107;

/// The path to connect to the socket `socket` on. Under a long CODEX_HOME (a Gasho account's), Codex's app-server puts
/// its socket in /tmp and leaves a link to it where it says its socket is: that path is too long to connect to, so
/// the link's target is.
pub(crate) fn reachable(socket: &str) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(socket);
    if socket.len() <= SOCKET_PATH_MAX {
        return path;
    }
    match std::fs::read_link(&path) {
        Ok(target) => path.parent().map_or(target.clone(), |dir| dir.join(&target)),
        Err(_) => path,
    }
}

impl CodexRpc {
    /// Connects to the app-server on `socket` and introduces this client; or why it cannot, as a line of the log has it
    /// (`util::aside`), with how far it came.
    pub async fn connect(socket: &str, version: &str, handler: Handler) -> Result<Arc<CodexRpc>, String> {
        let stream = UnixStream::connect(reachable(socket))
            .await
            .map_err(|e| format!("connect {socket}: {e}"))?;
        let (ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .map_err(|e| at_stage("WebSocket handshake", e))?;
        let (mut write, mut read) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let rpc = Arc::new(CodexRpc {
            out: Mutex::new(Some(tx)),
            waiting: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            ended: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        });
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if write.send(m).await.is_err() {
                    break;
                }
            }
        });
        {
            let rpc = rpc.clone();
            tokio::spawn(async move {
                while let Some(frame) = read.next().await {
                    match frame {
                        Ok(Message::Text(text)) => rpc.on_message(text.as_str(), &handler),
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                rpc.on_close(&handler);
            });
        }
        let hello = json!({
            "clientInfo": { "name": "gasho_daemon", "title": "Gasho", "version": version },
            // For thread/settings/update and turn/start's collaborationMode (Plan). Seen of 0.180.0: all it tells more
            // for it are notifications that codex_sessions.rs passes over.
            "capabilities": { "experimentalApi": true },
        });
        if let Err(e) = rpc.request("initialize", hello).await {
            rpc.close();
            return Err(e.at("initialize"));
        }
        rpc.send(&json!({ "method": "initialized" }));
        Ok(rpc)
    }

    pub fn open(&self) -> bool {
        !self.ended.load(Ordering::SeqCst) && !self.closing.load(Ordering::SeqCst)
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.request_with_timeout(method, params, REQUEST_TIMEOUT).await
    }

    /// `request`, which may take `timeout`. An answer that comes after it, or after the request was given up on, is
    /// passed over.
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        if !self.open() {
            return Err(RpcError::Closed("Codex との接続が切れています。".into()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap();
            // It may have ended since: on_close fails what waits only once, under this lock.
            if !self.open() {
                return Err(RpcError::Closed("Codex との接続が切れました。".into()));
            }
            waiting.insert(id, tx);
        }
        let mut waits = Waits {
            rpc: self,
            id,
            answered: false,
        };
        self.send(&json!({ "id": id, "method": method, "params": params }));
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => {
                waits.answered = true;
                r
            }
            Ok(Err(_)) => Err(RpcError::Closed("Codex との接続が切れました。".into())),
            Err(_) => Err(RpcError::Other(format!("Codex が {method} に答えませんでした。"))),
        }
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(&json!({ "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: &str) {
        self.send(&json!({ "id": id, "error": { "code": code, "message": message } }));
    }

    pub fn close(&self) {
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(out) = self.out.lock().unwrap().as_ref() {
            let _ = out.send(Message::Close(None));
        }
    }

    fn send(&self, message: &Value) {
        if !self.open() {
            return;
        }
        if let Some(out) = self.out.lock().unwrap().as_ref() {
            let _ = out.send(Message::text(message.to_string()));
        }
    }

    fn on_message(self: &Arc<Self>, text: &str, handler: &Handler) {
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let params = match m.get("params") {
            Some(Value::Object(p)) => p.clone(),
            _ => Map::new(),
        };
        if let Some(method) = m.get("method").and_then(Value::as_str) {
            let method = method.to_string();
            let incoming = match m.get("id") {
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
        let answer = match m.get("error").filter(|e| truthy(e)) {
            Some(e) => Err(RpcError::Failed {
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Codex がエラーを返しました。")
                    .to_string(),
                code: e.get("code").and_then(Value::as_i64),
                data: e.get("data").cloned(),
            }),
            None => Ok(m.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = w.send(answer);
    }

    fn on_close(self: &Arc<Self>, handler: &Handler) {
        if self.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        let waiting = std::mem::take(&mut *self.waiting.lock().unwrap());
        for (_, w) in waiting {
            let _ = w.send(Err(RpcError::Closed("Codex との接続が切れました。".into())));
        }
        // The task that writes ends once it has written what is left.
        self.out.lock().unwrap().take();
        handler(self, Incoming::Closed);
    }
}

/// Whether JavaScript takes a value as true.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
