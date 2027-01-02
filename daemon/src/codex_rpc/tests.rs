// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The connection to Codex's app-server, against a stand-in for it on a Unix socket (which the tests of
// codex_sessions.rs use too).
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::Message;

use super::*;

pub const THREAD: &str = "thread-1";

/// Answers a request the test chose to answer itself: a result, or an error's message.
pub type Answer = Arc<dyn Fn(&Value, &Fake) -> Result<Value, String> + Send + Sync>;

/// An answer kept back (hold), and whom it is for.
type Held = (mpsc::UnboundedSender<Message>, Message);

struct Client {
    id: u64,
    out: mpsc::UnboundedSender<Message>,
    tasks: Vec<AbortHandle>,
}

#[derive(Default)]
struct FakeState {
    calls: Vec<(String, Value)>,
    answers: Vec<Value>,
    clients: Vec<Client>,
    handlers: HashMap<String, Answer>,
    /// The methods whose answers are kept back (hold), and those answers.
    held: HashMap<String, Vec<Held>>,
    status: Value,
    next_client: u64,
}

/// Answers what gasho-daemon asks, and says what the test tells it to.
#[derive(Clone)]
pub struct Fake {
    state: Arc<Mutex<FakeState>>,
}

pub struct FakeAppServer {
    pub socket: PathBuf,
    pub fake: Fake,
    listener: AbortHandle,
}

impl Drop for FakeAppServer {
    fn drop(&mut self) {
        self.listener.abort();
        self.fake.drop_clients();
    }
}

impl FakeAppServer {
    pub fn start(socket: PathBuf) -> FakeAppServer {
        let fake = Fake {
            state: Arc::new(Mutex::new(FakeState {
                status: json!({ "type": "idle" }),
                ..FakeState::default()
            })),
        };
        let listener = UnixListener::bind(&socket).unwrap();
        let f = fake.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let f = f.clone();
                tokio::spawn(async move {
                    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    f.serve(ws);
                });
            }
        });
        FakeAppServer {
            socket,
            fake,
            listener: task.abort_handle(),
        }
    }
}

impl std::ops::Deref for FakeAppServer {
    type Target = Fake;
    fn deref(&self) -> &Fake {
        &self.fake
    }
}

impl Fake {
    fn serve(&self, ws: tokio_tungstenite::WebSocketStream<tokio::net::UnixStream>) {
        let (mut write, mut read) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
        let writer = tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if write.send(m).await.is_err() {
                    break;
                }
            }
        });
        let id = {
            let mut s = self.state.lock().unwrap();
            s.next_client += 1;
            s.next_client
        };
        let me = self.clone();
        let out = tx.clone();
        let reader = tokio::spawn(async move {
            while let Some(Ok(frame)) = read.next().await {
                if let Message::Text(text) = frame {
                    let m: Value = serde_json::from_str(text.as_str()).unwrap();
                    me.on_message(&out, m);
                }
            }
            me.state.lock().unwrap().clients.retain(|c| c.id != id);
        });
        self.state.lock().unwrap().clients.push(Client {
            id,
            out: tx,
            tasks: vec![writer.abort_handle(), reader.abort_handle()],
        });
    }

    fn on_message(&self, out: &mpsc::UnboundedSender<Message>, m: Value) {
        let Some(method) = m.get("method").and_then(Value::as_str) else {
            self.state.lock().unwrap().answers.push(m);
            return;
        };
        let params = m.get("params").cloned().unwrap_or(json!({}));
        let Some(id) = m.get("id") else {
            // A notification: kept with the calls, unanswered.
            self.state.lock().unwrap().calls.push((method.into(), params));
            return;
        };
        let handler = {
            let mut s = self.state.lock().unwrap();
            s.calls.push((method.into(), params.clone()));
            s.handlers.get(method).cloned()
        };
        let answer = match handler {
            Some(h) => h(&params, self),
            None => Ok(self.answer(method, &params)),
        };
        let reply = match answer {
            Ok(result) => json!({ "id": id, "result": result }),
            Err(message) => json!({ "id": id, "error": { "code": -32600, "message": message } }),
        };
        let reply = Message::text(reply.to_string());
        if let Some(held) = self.state.lock().unwrap().held.get_mut(method) {
            held.push((out.clone(), reply));
            return;
        }
        let _ = out.send(reply);
    }

    /// Keeps the answers to `method` back from now on, until `release`.
    pub fn hold(&self, method: &str) {
        self.state.lock().unwrap().held.entry(method.into()).or_default();
    }

    /// Sends the answers kept back, the newest first, and keeps none back from now on.
    pub fn release(&self, method: &str) {
        let held = self.state.lock().unwrap().held.remove(method).unwrap_or_default();
        for (out, reply) in held.into_iter().rev() {
            let _ = out.send(reply);
        }
    }

    fn answer(&self, method: &str, params: &Value) -> Value {
        let status = self.state.lock().unwrap().status.clone();
        let thread = json!({
            "id": params.get("threadId").cloned().unwrap_or(json!(THREAD)),
            "cwd": params.get("cwd").cloned().unwrap_or(json!("/work")),
            "status": status, "name": null, "createdAt": 100, "updatedAt": 200,
        });
        match method {
            "thread/start" | "thread/resume" => json!({ "thread": thread, "model": "gpt-test" }),
            // As Codex 0.162.0 answers: a new thread, with no name, that names the one it copies.
            "thread/fork" => {
                let mut copy = thread;
                copy["id"] = json!(format!("fork-{}", self.called("thread/fork").len()));
                copy["forkedFromId"] = params["threadId"].clone();
                json!({ "thread": copy, "model": "gpt-test" })
            }
            "thread/list" => json!({ "data": [], "nextCursor": null }),
            "turn/start" => {
                json!({ "turn": { "id": format!("turn-{}", self.called("turn/start").len()), "status": "inProgress" } })
            }
            "thread/turns/list" | "thread/items/list" => json!({ "data": [], "nextCursor": null }),
            _ => json!({}),
        }
    }

    /// The params of each call of `method`, in order.
    pub fn called(&self, method: &str) -> Vec<Value> {
        let s = self.state.lock().unwrap();
        s.calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// Which of `methods` were called, in the order they were.
    pub fn order(&self, methods: &[&str]) -> Vec<String> {
        let s = self.state.lock().unwrap();
        s.calls
            .iter()
            .map(|(m, _)| m.clone())
            .filter(|m| methods.contains(&m.as_str()))
            .collect()
    }

    pub fn answers(&self) -> Vec<Value> {
        self.state.lock().unwrap().answers.clone()
    }

    pub fn clients(&self) -> usize {
        self.state.lock().unwrap().clients.len()
    }

    pub fn handle(
        &self,
        method: &str,
        answer: impl Fn(&Value, &Fake) -> Result<Value, String> + Send + Sync + 'static,
    ) {
        self.state
            .lock()
            .unwrap()
            .handlers
            .insert(method.into(), Arc::new(answer));
    }

    pub fn set_status(&self, status: Value) {
        self.state.lock().unwrap().status = status;
    }

    fn broadcast(&self, m: Value) {
        for c in &self.state.lock().unwrap().clients {
            let _ = c.out.send(Message::text(m.to_string()));
        }
    }

    /// A notification about the thread (another thread's when `params` says so).
    pub fn notify(&self, method: &str, params: Value) {
        let mut p = json!({ "threadId": THREAD });
        p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        self.broadcast(json!({ "method": method, "params": p }));
    }

    /// A notification about the account, which names no thread.
    pub fn notify_account(&self, method: &str, params: Value) {
        self.broadcast(json!({ "method": method, "params": params }));
    }

    pub fn ask(&self, id: Value, method: &str, params: Value) {
        let mut p = json!({ "threadId": THREAD });
        p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        self.broadcast(json!({ "id": id, "method": method, "params": p }));
    }

    /// Ends every connection at once, without a closing handshake (`terminate` of ws).
    pub fn drop_clients(&self) {
        let clients = std::mem::take(&mut self.state.lock().unwrap().clients);
        for c in clients {
            for t in c.tasks {
                t.abort();
            }
        }
    }
}

/// Waits until `ok`, failing after `ms`.
pub async fn until(what: &str, ms: u64, mut ok: impl FnMut() -> bool) {
    let end = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
    while !ok() {
        assert!(tokio::time::Instant::now() < end, "timed out waiting: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

fn heard() -> (Handler, Arc<Mutex<Vec<Incoming>>>) {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let h = heard.clone();
    (Arc::new(move |_: &Arc<CodexRpc>, i| h.lock().unwrap().push(i)), heard)
}

#[tokio::test]
async fn it_introduces_itself_then_asks_and_gets_the_answer_or_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeAppServer::start(dir.path().join("s.sock"));
    let (handler, _) = heard();
    let rpc = CodexRpc::connect(server.socket.to_str().unwrap(), "0.0.0", handler)
        .await
        .unwrap();
    assert_eq!(
        server.called("initialize"),
        [
            json!({ "clientInfo": { "name": "gasho_daemon", "title": "Gasho", "version": "0.0.0" }, "capabilities": { "experimentalApi": true } })
        ]
    );
    until("initialized", 2000, || server.called("initialized").len() == 1).await;
    assert_eq!(
        rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap()["model"],
        "gpt-test"
    );
    server.handle("thread/resume", |_, _| Err("no rollout found for thread id x".into()));
    assert_eq!(
        rpc.request("thread/resume", json!({})).await,
        Err(RpcError::Failed {
            message: "no rollout found for thread id x".into(),
            code: Some(-32600),
            data: None
        })
    );
}

// 4rtofl/Gasho.Daemon#637
#[tokio::test]
async fn why_the_app_server_cannot_be_connected_to_has_in_the_files_of_the_log_how_far_it_came() {
    use crate::util::{kept, shown};
    let dir = tempfile::tempdir().unwrap();
    let why = async |socket: &std::path::Path| {
        let r = CodexRpc::connect(socket.to_str().unwrap(), "0.0.0", heard().0).await;
        r.err().unwrap()
    };
    // Nobody listens on its socket.
    let none = dir.path().join("none.sock");
    let e = why(&none).await;
    assert!(shown(&e).starts_with(&format!("connect {}: ", none.display())), "{e}");
    assert_eq!(kept(&e), shown(&e));
    // Who does is no app-server.
    let other = dir.path().join("other.sock");
    let listener = UnixListener::bind(&other).unwrap();
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let e = why(&other).await;
    assert!(!shown(&e).contains("handshake: "), "{e}");
    assert_eq!(kept(&e), format!("WebSocket handshake: {}", shown(&e)));
    // It refuses this client.
    let server = FakeAppServer::start(dir.path().join("s.sock"));
    server.handle("initialize", |_, _| Err("no seat for VanArsdel".into()));
    let e = why(&server.socket).await;
    assert_eq!(shown(&e), "no seat for VanArsdel");
    assert_eq!(kept(&e), "initialize: … (code -32600)");
}

#[tokio::test]
async fn what_the_app_server_says_and_asks_is_heard_and_an_ended_connection_fails_what_waits() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeAppServer::start(dir.path().join("s.sock"));
    let (handler, heard) = heard();
    let rpc = CodexRpc::connect(server.socket.to_str().unwrap(), "0.0.0", handler)
        .await
        .unwrap();
    server.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    server.ask(json!("r1"), "item/tool/requestUserInput", json!({}));
    until("both", 2000, || heard.lock().unwrap().len() == 2).await;
    {
        let h = heard.lock().unwrap();
        assert!(matches!(&h[0], Incoming::Notification { method, .. } if method == "thread/status/changed"));
        assert!(matches!(&h[1], Incoming::Request { id, .. } if *id == json!("r1")));
    }
    rpc.respond(&json!("r1"), json!({ "answers": {} }));
    until("the answer", 2000, || server.answers().iter().any(|a| a["id"] == "r1")).await;

    // An answer that never comes: the connection ends meanwhile.
    server.handle("turn/start", |_, f| {
        f.drop_clients();
        Ok(json!({}))
    });
    let r = rpc.request("turn/start", json!({})).await;
    assert!(matches!(r, Err(RpcError::Closed(_))), "{r:?}");
    until("closed", 2000, || {
        heard.lock().unwrap().last() == Some(&Incoming::Closed)
    })
    .await;
    assert!(!rpc.open());
    assert!(matches!(rpc.request("x", json!({})).await, Err(RpcError::Closed(_))));
}

// Under a long CODEX_HOME, the app-server's socket is a link to one in /tmp (Codex puts it there): the link's target is
// connected to. A short path, or a long one that is no link, is taken as it is.
#[test]
fn a_socket_path_too_long_to_connect_to_is_followed_to_the_link_codex_left() {
    let dir = tempfile::tempdir().unwrap();
    let deep = dir.path().join("a".repeat(60)).join("b".repeat(60));
    std::fs::create_dir_all(&deep).unwrap();
    let link = deep.join("app-server-control.sock");
    std::os::unix::fs::symlink("/tmp/codex-daemon-1000/abc", &link).unwrap();
    let link = link.to_str().unwrap();
    assert!(link.len() > super::SOCKET_PATH_MAX);
    assert_eq!(
        super::reachable(link),
        std::path::Path::new("/tmp/codex-daemon-1000/abc")
    );
    let missing = deep.join("none.sock");
    assert_eq!(super::reachable(missing.to_str().unwrap()), missing);
    assert_eq!(
        super::reachable("/h/.codex/s.sock"),
        std::path::Path::new("/h/.codex/s.sock")
    );
}

// 4rtofl/Gasho.Daemon#637: an agent may say in its error what it was given.
#[test]
fn the_files_of_the_log_have_the_code_of_an_agent_s_error_and_the_daemon_s_own_errors_whole() {
    let failed = |code| RpcError::Failed {
        message: "no such thread: Contoso".into(),
        code,
        data: None,
    };
    let own = "Codex との接続が切れました。";
    for (e, shown, kept) in [
        (failed(Some(-32600)), "no such thread: Contoso", "… (code -32600)"),
        (failed(None), "no such thread: Contoso", "…"),
        (RpcError::Closed(own.into()), own, own),
        (RpcError::Other(own.into()), own, own),
    ] {
        assert_eq!(crate::util::shown(&e.logged()), shown);
        assert_eq!(crate::util::kept(&e.logged()), kept);
    }
}

// 4rtofl/Gasho.Epic#1841
#[tokio::test]
async fn a_request_past_its_own_timeout_is_no_longer_waited_for_and_its_late_answer_is_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeAppServer::start(dir.path().join("s.sock"));
    let rpc = CodexRpc::connect(server.socket.to_str().unwrap(), "0.0.0", heard().0)
        .await
        .unwrap();
    // An answer in time is the request's.
    let soon = Duration::from_secs(10);
    let r = rpc.request_with_timeout("thread/start", json!({}), soon).await;
    assert_eq!(r.unwrap()["model"], "gpt-test");
    assert!(rpc.waiting.lock().unwrap().is_empty());

    server.hold("command/exec");
    let r = rpc
        .request_with_timeout("command/exec", json!({}), Duration::from_millis(50))
        .await;
    assert_eq!(
        r,
        Err(RpcError::Other("Codex が command/exec に答えませんでした。".into()))
    );
    assert!(rpc.waiting.lock().unwrap().is_empty());
    until("the request", 2000, || server.called("command/exec").len() == 1).await;
    server.release("command/exec");
    // The connection goes on, and the answer of the next request is its own.
    let r = rpc.request("thread/start", json!({})).await;
    assert_eq!(r.unwrap()["model"], "gpt-test");
    assert!(rpc.open());
}

// 4rtofl/Gasho.Epic#1841
#[tokio::test]
async fn a_request_given_up_on_is_no_longer_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeAppServer::start(dir.path().join("s.sock"));
    let rpc = CodexRpc::connect(server.socket.to_str().unwrap(), "0.0.0", heard().0)
        .await
        .unwrap();
    server.hold("command/exec");
    let asking = {
        let rpc = rpc.clone();
        tokio::spawn(async move {
            rpc.request_with_timeout("command/exec", json!({}), Duration::from_secs(60))
                .await
        })
    };
    until("the request", 2000, || server.called("command/exec").len() == 1).await;
    assert_eq!(rpc.waiting.lock().unwrap().len(), 1);
    asking.abort();
    assert!(asking.await.unwrap_err().is_cancelled());
    assert!(rpc.waiting.lock().unwrap().is_empty());
    server.release("command/exec");
    let r = rpc.request("thread/start", json!({})).await;
    assert_eq!(r.unwrap()["model"], "gpt-test");
}
