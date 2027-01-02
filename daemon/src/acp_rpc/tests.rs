// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A stand-in for `agy acp` (Antigravity CLI 1.5.25), in this process: what it says has the shapes seen of the real one
// (4rtofl/Gasho.Daemon#97's comments). Never the real agy: it is not to be run by tests. A connection to it is one
// process of agy; what it keeps of its conversations (World) outlives the connection, as agy's files do.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};

use super::{AcpRpc, Handler, Incoming, RpcError};

/// Waits until `f` holds, 5 s at most.
pub(crate) async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..500 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out");
}

/// The models agy 1.5.25 offers (configOptions' model), its default first.
pub(crate) const MODELS: [(&str, &str); 8] = [
    ("gemini-4-neon", "Gemini 4 Neon"),
    ("gemini-4-carbon", "Gemini 4 Carbon"),
    ("gemini-4-hydrogen", "Gemini 4 Hydrogen"),
    ("gemini-pro-orchestrator-neon", "Gemini Pro Orchestrator Neon"),
    ("gemini-pro-orchestrator", "Gemini Pro Orchestrator"),
    ("gemini-pro-orchestrator-argon", "Gemini Pro Orchestrator Argon"),
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
];

/// The thinking levels of a model, as agy 1.5.26 had them: Carbon and the Claude models have no "xhigh", and the
/// Orchestrator models have no thought_level at all.
pub(crate) fn levels_of(model: &str) -> Vec<&'static str> {
    if model.starts_with("gemini-pro-orchestrator") {
        vec![]
    } else if model == "gemini-4-carbon" || model.starts_with("claude-") {
        vec!["low", "medium", "high"]
    } else {
        vec!["low", "medium", "high", "xhigh"]
    }
}

/// The level a model takes switched to from one without levels (its default): Neon's "high", the others' "medium".
fn default_level_of(model: &str) -> &'static str {
    if model == "gemini-4-neon" { "high" } else { "medium" }
}

/// The level agy 1.5.26 keeps switching a conversation from a model at `level` to `model`: the same when the model has
/// it, else the nearest below, else the lowest it has; its default when the model it leaves has none.
fn level_after(level: &str, model: &str) -> String {
    let levels = levels_of(model);
    if levels.is_empty() || level.is_empty() {
        return if levels.is_empty() {
            String::new()
        } else {
            default_level_of(model).into()
        };
    }
    let order = ["low", "medium", "high", "xhigh"];
    let wanted = order.iter().position(|l| *l == level).unwrap_or(0);
    order[..=wanted]
        .iter()
        .rev()
        .find(|l| levels.contains(l))
        .or(levels.first())
        .unwrap()
        .to_string()
}

/// A conversation agy keeps.
#[derive(Clone, Debug)]
pub(crate) struct FakeConversation {
    pub cwd: String,
    pub title: Option<String>,
    /// What was said: (user or agent, text), and other updates ("update", its JSON).
    pub said: Vec<(&'static str, String)>,
    pub model: String,
    /// Empty on a model without thinking levels.
    pub level: String,
    /// What `_meta.antigravity.systemPrompt.append` gave it.
    pub append: Option<String>,
    /// Its mode (configOptions' "mode"): "default" when it opens, also again on session/resume and session/load.
    pub mode: String,
}

#[derive(Default)]
pub(crate) struct World {
    pub logged_in: bool,
    /// The message of session/new's -32000 when not logged in, if not "Authentication required".
    pub login_message: Option<&'static str>,
    /// agy offers no "auto" mode (one older than it, or one that left it out).
    pub without_auto: bool,
    /// agy offers "auto" but refuses to switch to it, as it does without the sandbox of its terminal (the error's shape is
    /// a guess: not seen of the real agy).
    pub refuse_auto: bool,
    /// agy answers the switch to "auto" without an error, but stays in the mode it was in (not seen of the real agy).
    pub ignore_auto: bool,
    /// The mode agy offers but refuses to switch to, other than "auto" (as `refuse_auto`: its shape is a guess).
    pub refuse: Option<&'static str>,
    /// The options (configId) whose switch is answered with this error.
    pub refuse_config: HashMap<&'static str, Value>,
    /// How many of the next session/load and session/resume fail.
    pub refuse_open: usize,
    /// configOptions names no model (not seen of the real agy).
    pub without_models: bool,
    /// The models whose turns end at once with this text, as agy ends one at a usage limit: without an error.
    pub spent: HashMap<&'static str, &'static str>,
    /// The models whose turns end with this error of session/prompt.
    pub fails: HashMap<&'static str, Value>,
    /// The processes started, and those still running.
    pub started: usize,
    pub running: usize,
    /// The folder and the words of each process started with `connect_in`, in order.
    pub starts: Vec<(String, Vec<String>)>,
    /// Every message received, in the order received.
    pub received: Vec<Value>,
    pub conversations: IndexMap<String, FakeConversation>,
    pub closed: HashSet<String>,
    /// Methods whose next request is held, unanswered, until its Notify is told (once).
    pub hold: HashMap<&'static str, Arc<Notify>>,
    /// How many times a process asked the client something (a permission, a question).
    pub asked: usize,
    /// The tool that a turn whose prompt says "道具を使って" calls, and what that answers.
    pub tool: Option<(&'static str, String)>,
    /// Where a turn whose prompt says "区切り" waits, once it has begun to write (release).
    pub gate: Arc<Notify>,
    /// The processes are the mock of agy's (mock_agents/agy.rs), which keeps its conversations in this folder, and not
    /// the stand-in's.
    pub mock: Option<std::path::PathBuf>,
    /// The output of each process started, the latest last (say, end).
    outs: Vec<mpsc::UnboundedSender<String>>,
    next: u64,
}

/// What the stand-in's output is told to end with (FakeAgy::end).
const END: &str = "\u{0}end";

/// The output of a process of the stand-in, and its input.
pub(crate) type FakeOut = tokio::io::ReadHalf<tokio::io::DuplexStream>;
pub(crate) type FakeIn = tokio::io::WriteHalf<tokio::io::DuplexStream>;

#[derive(Clone)]
pub(crate) struct FakeAgy {
    pub world: Arc<Mutex<World>>,
}

/// One process of the stand-in.
struct Conn {
    world: Arc<Mutex<World>>,
    out: mpsc::UnboundedSender<String>,
    /// What this process asked of the client, by its id ("1", "2", … as agy numbers them).
    asks: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    next_ask: AtomicU64,
    /// The client offered to answer questions as forms (clientCapabilities.elicitation.form).
    forms: Mutex<bool>,
    /// The prompt being answered (its request id), and a prompt sent while it is (steering).
    active: Mutex<Option<Value>>,
    steered: Mutex<Option<(Value, String)>>,
    steer: Notify,
    cancel: Notify,
}

/// An error as an agent written with the ACP library answers any exception with: why is only in its data.
pub(crate) fn internal_error(why: &str) -> Value {
    json!({ "code": -32603, "message": "Internal error", "data": { "details": why } })
}

impl FakeAgy {
    pub fn new() -> FakeAgy {
        FakeAgy {
            world: Arc::new(Mutex::new(World {
                logged_in: true,
                ..World::default()
            })),
        }
    }

    /// Starts a process of the stand-in in `cwd` with `args` (as `agy` would be), and connects to it.
    pub fn connect_in(&self, cwd: &str, args: &[String], handler: Handler) -> Arc<AcpRpc> {
        self.world.lock().unwrap().starts.push((cwd.into(), args.to_vec()));
        self.connect(handler)
    }

    /// Starts a process of the stand-in, and connects to it.
    pub fn connect(&self, handler: Handler) -> Arc<AcpRpc> {
        let (client_read, client_write) = self.process();
        AcpRpc::over(client_read, client_write, handler)
    }

    /// Starts a process of the stand-in in `cwd` with `args`, as a relay starts it (acp_relay.rs): its output and its
    /// input.
    pub fn process_in(&self, cwd: &str, args: &[String]) -> (FakeOut, FakeIn) {
        self.world.lock().unwrap().starts.push((cwd.into(), args.to_vec()));
        self.process()
    }

    /// Starts a process of the stand-in: its output and its input.
    pub fn process(&self) -> (FakeOut, FakeIn) {
        let (client, agent) = tokio::io::duplex(1 << 20);
        let (client_read, client_write) = tokio::io::split(client);
        let (agent_read, mut agent_write) = tokio::io::split(agent);
        let mock = self.world.lock().unwrap().mock.clone();
        if let Some(dir) = mock {
            use crate::mock_agents::agy::{serve, store_in};
            tokio::spawn(serve(agent_read, agent_write, store_in(dir), false));
            return (client_read, client_write);
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let (end_tx, mut end_rx) = oneshot::channel::<()>();
        {
            let mut w = self.world.lock().unwrap();
            w.started += 1;
            w.running += 1;
            w.outs.push(tx.clone());
        }
        let conn = Arc::new(Conn {
            world: self.world.clone(),
            out: tx,
            asks: Mutex::default(),
            next_ask: AtomicU64::new(1),
            forms: Mutex::new(false),
            active: Mutex::default(),
            steered: Mutex::default(),
            steer: Notify::new(),
            cancel: Notify::new(),
        });
        // Writes until the process ends (its input closed), with what it was doing.
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    line = rx.recv() => match line {
                        Some(line) if line == END => break,
                        Some(line) if agent_write.write_all(line.as_bytes()).await.is_ok() => {}
                        _ => break,
                    },
                    _ = &mut end_rx => break,
                }
            }
            let _ = agent_write.shutdown().await;
        });
        let world = self.world.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(agent_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(m) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                world.lock().unwrap().received.push(m.clone());
                on_message(&conn, m);
            }
            // The input closed: agy ends.
            world.lock().unwrap().running -= 1;
            let _ = end_tx.send(());
            drop(conn);
        });
        (client_read, client_write)
    }

    /// Writes a piece of the agent's answer in a conversation, from its latest process (as it does while it works).
    pub fn say(&self, session: &str, text: &str) {
        self.tell(
            session,
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
        );
    }

    /// Tells an update of the session from its latest process.
    pub fn tell(&self, session: &str, update: Value) {
        let m = json!({ "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update } });
        if let Some(out) = self.world.lock().unwrap().outs.last() {
            let _ = out.send(format!("{m}\n"));
        }
    }

    /// Puts a conversation of its latest process in `mode`, as the person does in agy's own screen.
    pub fn switch(&self, session: &str, mode: &str) {
        let mut w = self.world.lock().unwrap();
        w.conversations.get_mut(session).unwrap().mode = mode.into();
        let update = json!({ "sessionUpdate": "config_option_update", "configOptions": config_of(&w, session) });
        let m = json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update } });
        if let Some(out) = w.outs.last() {
            let _ = out.send(format!("{m}\n"));
        }
    }

    /// Asks the client `method` from its latest process, by the request id `id`: what the client answers is in
    /// `received`.
    pub fn ask(&self, id: &str, method: &str, params: Value) {
        let m = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut w = self.world.lock().unwrap();
        w.asked += 1;
        if let Some(out) = w.outs.last() {
            let _ = out.send(format!("{m}\n"));
        }
    }

    /// Lets a turn waiting at its "区切り" go on.
    pub fn release(&self) {
        self.world.lock().unwrap().gate.notify_one();
    }

    /// Ends the latest process by itself (as agy does when it fails): its output closes.
    pub fn end(&self) {
        if let Some(out) = self.world.lock().unwrap().outs.pop() {
            let _ = out.send(END.into());
        }
    }

    /// The messages received of `method`, in order.
    pub fn received(&self, method: &str) -> Vec<Value> {
        let w = self.world.lock().unwrap();
        w.received
            .iter()
            .filter(|m| m.get("method").and_then(Value::as_str) == Some(method))
            .cloned()
            .collect()
    }

    pub fn conversation(&self, id: &str) -> Option<FakeConversation> {
        self.world.lock().unwrap().conversations.get(id).cloned()
    }

    /// Adds a conversation an earlier process kept.
    pub fn keep(&self, id: &str, cwd: &str, title: &str, said: Vec<(&'static str, &str)>) {
        self.world.lock().unwrap().conversations.insert(
            id.into(),
            FakeConversation {
                cwd: cwd.into(),
                title: Some(title.into()),
                said: said.into_iter().map(|(r, t)| (r, t.to_string())).collect(),
                model: "gemini-4-neon".into(),
                level: "high".into(),
                append: None,
                mode: "default".into(),
            },
        );
    }
}

impl Conn {
    fn send(&self, m: Value) {
        let mut m = m;
        m["jsonrpc"] = json!("2.0");
        let _ = self.out.send(format!("{m}\n"));
    }

    fn result(&self, id: &Value, result: Value) {
        self.send(json!({ "id": id, "result": result }));
    }

    fn error(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({ "id": id, "error": { "code": code, "message": message } }));
    }

    fn update(&self, session: &str, update: Value) {
        self.send(json!({ "method": "session/update", "params": { "sessionId": session, "update": update } }));
    }

    fn chunk(&self, session: &str, kind: &str, text: &str) {
        self.update(
            session,
            json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } }),
        );
    }

    /// Asks the client: the id is a string, as agy's are.
    async fn ask(&self, method: &str, params: Value) -> Value {
        let id = self.next_ask.fetch_add(1, Ordering::SeqCst).to_string();
        self.world.lock().unwrap().asked += 1;
        let (tx, rx) = oneshot::channel();
        self.asks.lock().unwrap().insert(id.clone(), tx);
        self.send(json!({ "id": id, "method": method, "params": params }));
        rx.await.unwrap_or(Value::Null)
    }

    fn config(&self, session: &str) -> Value {
        config_of(&self.world.lock().unwrap(), session)
    }

    /// What follows a conversation's start: its commands, and the size of its context.
    fn after_start(&self, session: &str) {
        self.update(
            session,
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [
                { "name": "goal", "description": "Run until the specified goal is completely finished." },
                { "name": "compact", "description": "Compact the conversation now." },
            ] }),
        );
        self.update(
            session,
            json!({ "sessionUpdate": "usage_update", "used": 0, "size": 1048576 }),
        );
    }

    fn opened(&self, session: &str) -> Value {
        let (available, current) = {
            let w = self.world.lock().unwrap();
            let available: Vec<Value> = modes(&w)
                .iter()
                .map(|(id, name, description)| json!({ "id": id, "name": name, "description": description }))
                .collect();
            (available, w.conversations[session].mode.clone())
        };
        json!({
            "sessionId": session,
            "models": { "availableModels": [], "currentModelId": "gemini-4-neon-high" },
            "modes": { "availableModes": available, "currentModeId": current },
            "configOptions": self.config(session),
            "_meta": { "antigravity": { "tier": {} } },
        })
    }
}

/// The options of a conversation, as agy tells them.
fn config_of(w: &World, session: &str) -> Value {
    let c = &w.conversations[session];
    let models: Vec<Value> = MODELS.iter().map(|(v, n)| json!({ "value": v, "name": n })).collect();
    let levels: Vec<Value> = levels_of(&c.model)
        .iter()
        .map(|l| json!({ "value": l, "name": if *l == "xhigh" { "Extra".to_string() } else { capital(l) } }))
        .collect();
    let mut config = Vec::new();
    if !w.without_models {
        config.push(json!({ "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": c.model, "options": models }));
    }
    // A model without thinking levels has no thought_level.
    if !levels.is_empty() {
        config.push(json!({ "id": "thought_level", "name": "Thinking Level", "category": "thought_level", "type": "select", "currentValue": c.level, "options": levels }));
    }
    let modes: Vec<Value> = modes(w)
        .iter()
        .map(|(v, n, _)| json!({ "value": v, "name": n }))
        .collect();
    config.push(json!({ "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": c.mode, "options": modes }));
    json!(config)
}

/// The modes agy 1.5.32 offers: (id, name, description).
fn modes(w: &World) -> Vec<(&'static str, &'static str, &'static str)> {
    [
        (
            "default",
            "Default",
            "Ask before edits and commands, per your permission settings.",
        ),
        (
            "accept-edits",
            "Accept Edits",
            "Approve file edits in the workspace without asking.",
        ),
        (
            "auto",
            "Auto",
            "Approve edits and safe commands; ask before irreversible actions.",
        ),
        ("plan", "Plan", "Plan carefully before executing a task."),
    ]
    .into_iter()
    .filter(|(id, _, _)| *id != "auto" || !w.without_auto)
    .collect()
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn str_of<'a>(m: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut v = m;
    for k in path {
        v = v.get(k)?;
    }
    v.as_str()
}

fn on_message(conn: &Arc<Conn>, m: Value) {
    let id = m.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = m.get("method").and_then(Value::as_str) else {
        // An answer to what the stand-in asked.
        if let Some(key) = id.as_str()
            && let Some(tx) = conn.asks.lock().unwrap().remove(key)
        {
            let _ = tx.send(m.get("result").cloned().unwrap_or(Value::Null));
        }
        return;
    };
    let held = conn.world.lock().unwrap().hold.remove(method);
    if let Some(gate) = held {
        let conn = conn.clone();
        tokio::spawn(async move {
            gate.notified().await;
            on_message(&conn, m);
        });
        return;
    }
    let p = m.get("params").cloned().unwrap_or(json!({}));
    let session = str_of(&p, &["sessionId"]).unwrap_or("").to_string();
    match method {
        "initialize" => {
            *conn.forms.lock().unwrap() = p.pointer("/clientCapabilities/elicitation/form").is_some();
            let mut auth = vec![json!({ "id": "oauth-personal", "name": "Log in with Google" })];
            if p.pointer("/clientCapabilities/auth/terminal") == Some(&json!(true)) {
                auth.push(json!({ "id": "terminal-login", "name": "Log in from the terminal", "type": "terminal", "args": ["--login"] }));
            }
            let caps = json!({
                "loadSession": true,
                "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true },
                "sessionCapabilities": { "resume": {}, "close": {}, "load": {}, "list": {}, "additionalDirectories": {}, "fork": {} },
                "auth": { "logout": {} },
                "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true }, "autoReview": true } },
            });
            conn.result(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentCapabilities": caps,
                    "load_session": true,
                    "agentInfo": { "name": "Antigravity ACP Server", "version": "1.5.25" },
                    "authMethods": auth,
                }),
            );
        }
        "session/new" => {
            let refused = {
                let w = conn.world.lock().unwrap();
                (!w.logged_in).then(|| w.login_message.unwrap_or("Authentication required"))
            };
            if let Some(message) = refused {
                return conn.error(&id, -32000, message);
            }
            let sid = {
                let mut w = conn.world.lock().unwrap();
                w.next += 1;
                let sid = format!("00000000-0000-4000-8000-{:012}", w.next);
                w.conversations.insert(
                    sid.clone(),
                    FakeConversation {
                        cwd: str_of(&p, &["cwd"]).unwrap_or("").into(),
                        title: None,
                        said: Vec::new(),
                        model: "gemini-4-neon".into(),
                        level: "high".into(),
                        append: str_of(&p, &["_meta", "antigravity", "systemPrompt", "append"]).map(String::from),
                        mode: "default".into(),
                    },
                );
                sid
            };
            conn.result(&id, conn.opened(&sid));
            conn.after_start(&sid);
        }
        "session/list" => {
            let w = conn.world.lock().unwrap();
            let sessions: Vec<Value> = w
                .conversations
                .iter()
                .rev()
                .map(|(sid, c)| json!({ "sessionId": sid, "cwd": c.cwd, "title": c.title, "updatedAt": "2026-12-08T02:32:55Z" }))
                .collect();
            drop(w);
            conn.result(&id, json!({ "sessions": sessions }));
        }
        "session/load" | "session/resume" => {
            let said = {
                let mut w = conn.world.lock().unwrap();
                if w.refuse_open > 0 {
                    w.refuse_open -= 1;
                    drop(w);
                    return conn.error(&id, -32603, "cannot start the MCP server");
                }
                if !w.conversations.contains_key(&session) {
                    drop(w);
                    return conn.error(&id, -32002, &format!("Session not found: {session}"));
                }
                w.closed.remove(&session);
                let c = w.conversations.get_mut(&session).unwrap();
                // The model and its level go back to the defaults, after session/resume as after session/load (as
                // agy 1.5.25 did).
                c.model = "gemini-4-neon".into();
                c.level = "high".into();
                c.mode = "default".into();
                c.said.clone()
            };
            if method == "session/load" {
                for (role, text) in &said {
                    if *role == "update" {
                        conn.update(&session, serde_json::from_str(text).unwrap());
                        continue;
                    }
                    let kind = if *role == "user" {
                        "user_message_chunk"
                    } else {
                        "agent_message_chunk"
                    };
                    conn.chunk(&session, kind, text);
                }
            }
            conn.result(&id, conn.opened(&session));
            conn.after_start(&session);
            let title = conn.world.lock().unwrap().conversations[&session].title.clone();
            if let Some(t) = title {
                conn.update(&session, json!({ "sessionUpdate": "session_info_update", "title": t }));
            }
        }
        "session/close" => {
            conn.world.lock().unwrap().closed.insert(session);
            conn.result(&id, json!({}));
        }
        "session/set_config_option" => {
            let value = str_of(&p, &["value"]).unwrap_or("").to_string();
            let config = str_of(&p, &["configId"]).unwrap_or("").to_string();
            let refusal = conn.world.lock().unwrap().refuse_config.get(config.as_str()).cloned();
            if let Some(error) = refusal {
                return conn.send(json!({ "id": id, "error": error }));
            }
            {
                let mut w = conn.world.lock().unwrap();
                let offered = modes(&w).iter().any(|(m, _, _)| *m == value);
                let refused = (value == "auto" && w.refuse_auto) || w.refuse == Some(value.as_str());
                let ignored = value == "auto" && w.ignore_auto;
                let Some(c) = w.conversations.get_mut(&session) else {
                    drop(w);
                    return conn.error(&id, -32002, &format!("Session not found: {session}"));
                };
                match config.as_str() {
                    "model" if MODELS.iter().any(|(v, _)| *v == value) => {
                        c.level = level_after(&c.level, &value);
                        c.model = value;
                    }
                    "thought_level" if levels_of(&c.model).contains(&value.as_str()) => c.level = value,
                    "mode" if refused => {
                        drop(w);
                        return conn.error(
                            &id,
                            -32603,
                            &format!("{value} mode needs the terminal sandbox, which is not available"),
                        );
                    }
                    "mode" if ignored => {}
                    "mode" if offered => c.mode = value,
                    _ => {
                        drop(w);
                        return conn.error(&id, -32602, "Invalid params");
                    }
                }
            }
            let config = conn.config(&session);
            conn.result(&id, json!({ "configOptions": config }));
            conn.update(
                &session,
                json!({ "sessionUpdate": "config_option_update", "configOptions": config }),
            );
        }
        "session/cancel" => conn.cancel.notify_one(),
        "session/prompt" => {
            if conn.world.lock().unwrap().closed.contains(&session) {
                return conn.error(&id, -32002, &format!("Session not found: {session}"));
            }
            let text: String = p
                .get("prompt")
                .and_then(Value::as_array)
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter_map(|b| str_of(b, &["text"]))
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let active = conn.active.lock().unwrap().clone();
            if let Some(first) = active {
                // Sent while a turn goes on: the first prompt ends at once, without its usage; the turn goes on.
                conn.result(&first, json!({ "stopReason": "end_turn" }));
                *conn.steered.lock().unwrap() = Some((id, text));
                conn.steer.notify_one();
                return;
            }
            *conn.active.lock().unwrap() = Some(id.clone());
            let conn = conn.clone();
            tokio::spawn(async move { turn(conn, id, session, text, p).await });
        }
        _ => conn.error(&id, -32601, &format!("Method not found: {method}")),
    }
}

fn usage(total: i64) -> Value {
    json!({ "inputTokens": total - 20, "outputTokens": 20, "cachedReadTokens": 0, "cachedWriteTokens": 0, "thoughtTokens": 5, "totalTokens": total })
}

/// Answers a prompt. What it does depends on its text: "権限" asks to run a command (refused, it ends the turn with
/// nothing said, but for "断られたら答える"), "質問" asks a question, "長く" writes until it is cancelled or another
/// prompt comes. "工程を書いて" writes its steps with Gasho's set_steps first.
async fn turn(conn: Arc<Conn>, id: Value, session: String, text: String, params: Value) {
    let first = {
        let mut w = conn.world.lock().unwrap();
        let c = w.conversations.get_mut(&session).unwrap();
        c.said.push(("user", text.clone()));
        let first = c.title.is_none();
        if first {
            c.title = Some(format!("題：{}", text.chars().take(10).collect::<String>()));
        }
        first.then(|| c.title.clone().unwrap())
    };
    if let Some(t) = first {
        conn.update(&session, json!({ "sessionUpdate": "session_info_update", "title": t }));
    }
    conn.chunk(&session, "agent_thought_chunk", "Thinking about it.");
    // "区切り": it begins to write, and waits to be let go on (FakeAgy::release) before it does the rest.
    if text.contains("区切り") {
        conn.chunk(&session, "agent_message_chunk", "書きはじめ。");
        let gate = conn.world.lock().unwrap().gate.clone();
        gate.notified().await;
        conn.chunk(&session, "agent_message_chunk", "書きおわり。");
    }
    if text.contains("工程を書いて") {
        let mut call = json!({ "sessionUpdate": "tool_call", "toolCallId": format!("call_steps{}", text.len()), "name": "mcp_gasho_set_steps",
            "title": "set_steps", "kind": "other", "status": "pending", "rawInput": { "steps": [
                { "title": "入口を調べる", "status": "completed" }, { "title": "入口を直す", "status": "in_progress" }] } });
        conn.update(&session, call.clone());
        call["sessionUpdate"] = json!("tool_call_update");
        call["status"] = json!("completed");
        call["content"] = json!([{ "type": "content", "content": { "type": "text", "text": "工程を受けました（2 件中 1 件完了）。" } }]);
        conn.update(&session, call);
    }
    if text.contains("道具を使って") {
        let (name, answer) = conn.world.lock().unwrap().tool.clone().unwrap();
        let id = format!("call_{name}");
        let content = json!([{ "type": "content", "content": { "type": "text", "text": answer } }]);
        for update in [
            json!({ "sessionUpdate": "tool_call", "toolCallId": id, "name": name, "title": name, "kind": "other", "status": "pending", "rawInput": {} }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "content": content }),
        ] {
            conn.update(&session, update);
        }
    }
    let finish = |reply: String, stop: &str| {
        if !reply.is_empty() {
            conn.chunk(&session, "agent_message_chunk", &reply);
            let mut w = conn.world.lock().unwrap();
            w.conversations.get_mut(&session).unwrap().said.push(("agent", reply));
        }
        conn.update(
            &session,
            json!({ "sessionUpdate": "usage_update", "used": 9769, "size": 1048576 }),
        );
        conn.result(&id, json!({ "stopReason": stop, "usage": usage(19461) }));
    };
    let (spent, fails) = {
        let w = conn.world.lock().unwrap();
        let model = w.conversations[&session].model.as_str();
        (w.spent.get(model).copied(), w.fails.get(model).cloned())
    };
    if let Some(error) = fails {
        *conn.active.lock().unwrap() = None;
        return conn.send(json!({ "id": id, "error": error }));
    }
    if let Some(last) = spent {
        *conn.active.lock().unwrap() = None;
        return finish(last.into(), "end_turn");
    }
    let call_id = format!(
        "call_{}",
        conn.next_ask.load(Ordering::SeqCst) * 1000 + text.len() as u64
    );
    let reply = if text.contains("権限") || text.contains("/tmp") {
        // A command, or (Gasho's hook answering force_ask, agy 1.5.26) a file written into /tmp: asked about alike.
        let call = if text.contains("/tmp") {
            json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "write_file", "args": { "Path": "/tmp/agy-check.txt", "Content": "x" },
                "status": "in_progress", "kind": "edit", "title": "File ../../../tmp/agy-check.txt", "locations": [{ "path": "/tmp/agy-check.txt" }] })
        } else {
            json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "run_command", "args": { "CommandLine": "touch x.txt" },
                "status": "in_progress", "kind": "execute", "title": "touch x.txt", "rawInput": { "CommandLine": "touch x.txt", "WaitMsBeforeAsync": 5000 } })
        };
        conn.update(&session, call.clone());
        let mut pending = call.clone();
        pending["sessionUpdate"] = json!("tool_call_update");
        pending["status"] = json!("pending");
        conn.update(&session, pending.clone());
        pending["sessionUpdate"] = json!("tool_call");
        let answer = conn
            .ask(
                "session/request_permission",
                json!({ "sessionId": session, "toolCall": pending, "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                ] }),
            )
            .await;
        let mut done = call.clone();
        done["sessionUpdate"] = json!("tool_call_update");
        if str_of(&answer, &["outcome", "optionId"]) == Some("allow") {
            done["status"] = json!("completed");
            done["content"] =
                json!([{ "type": "content", "content": { "type": "text", "text": "Command exited with code 0." } }]);
            done["rawOutput"] = json!({ "exit_code": 0 });
            conn.update(&session, done);
            "許可を受けました".to_string()
        } else {
            done["status"] = json!("failed");
            done["content"] = json!([{ "type": "content", "content": { "type": "text", "text": "permission check failed for unsandboxed \"touch x.txt\": user denied permission to run command" } }]);
            conn.update(&session, done);
            if str_of(&answer, &["outcome", "outcome"]) == Some("cancelled") {
                *conn.active.lock().unwrap() = None;
                return finish(String::new(), "cancelled");
            }
            if text.contains("断られたら答える") {
                "やめておきます。".to_string()
            } else {
                String::new()
            }
        }
    } else if text.contains("質問") {
        let asked = json!({ "questions": [{ "is_multi_select": false, "options": ["A", "B"], "question": "A と B のどちらで進めますか？" }] });
        let call_id = format!("call_q{}", text.len());
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "name": "ask_question", "status": "in_progress", "kind": "other", "title": "Run ask_question", "rawInput": asked, "args": asked });
        conn.update(&session, call.clone());
        let forms = *conn.forms.lock().unwrap();
        if !forms {
            *conn.active.lock().unwrap() = None;
            return finish("質問\n- [1] A\n- [2] B".into(), "end_turn");
        }
        let mut params = json!({ "sessionId": session, "toolCallId": call_id, "mode": "form", "message": "The agent has a question.",
            "requestedSchema": { "type": "object", "properties": {
                "q1": { "type": "string", "title": "A と B のどちらで進めますか？", "oneOf": [{ "const": "1", "title": "A" }, { "const": "2", "title": "B" }] },
                "q1_other": { "type": "string", "title": "Other", "description": "Optional free-form answer to: A と B のどちらで進めますか？" },
            } } });
        // agy 1.5.25 names the tool call; one that does not is asked for as well.
        if text.contains("番号なし") {
            params.as_object_mut().unwrap().remove("toolCallId");
        }
        let answer = conn.ask("elicitation/create", params).await;
        // agy ends ask_question with nothing in its result.
        let mut done = call;
        done["sessionUpdate"] = json!("tool_call_update");
        done["status"] = json!("completed");
        conn.update(&session, done);
        format!("答え：{}", answer.get("content").cloned().unwrap_or(json!(null)))
    } else if text.contains("長く") {
        conn.chunk(&session, "agent_message_chunk", "書きはじめ。");
        tokio::select! {
            _ = conn.cancel.notified() => {
                *conn.active.lock().unwrap() = None;
                return finish(String::new(), "cancelled");
            }
            // Not one that came to an earlier turn: it was answered there, but may still be told here.
            _ = async {
                while conn.steered.lock().unwrap().is_none() {
                    conn.steer.notified().await;
                }
            } => {}
        }
        "書きおわり。".to_string()
    } else {
        let kinds: Vec<&str> = params
            .get("prompt")
            .and_then(Value::as_array)
            .map(|b| b.iter().filter_map(|b| str_of(b, &["type"])).collect())
            .unwrap_or_default();
        format!("応答：{text}（{}）", kinds.join(","))
    };
    let steered = conn.steered.lock().unwrap().take();
    *conn.active.lock().unwrap() = None;
    let Some((second, more)) = steered else {
        return finish(reply, "end_turn");
    };
    // The text being written is written to its end; then the prompt sent meanwhile is answered.
    conn.chunk(&session, "agent_message_chunk", &format!("{reply}足された発言：{more}"));
    conn.update(
        &session,
        json!({ "sessionUpdate": "usage_update", "used": 9900, "size": 1048576 }),
    );
    conn.result(&second, json!({ "stopReason": "end_turn", "usage": usage(30000) }));
}

// ---- the connection itself ----

fn hearing() -> (Handler, Arc<Mutex<Vec<Incoming>>>) {
    let heard: Arc<Mutex<Vec<Incoming>>> = Arc::default();
    let h = heard.clone();
    (
        Arc::new(move |_: &Arc<AcpRpc>, m: Incoming| h.lock().unwrap().push(m)),
        heard,
    )
}

#[tokio::test]
async fn a_request_is_answered_by_its_number_and_the_agents_own_requests_keep_their_string_ids() {
    let agy = FakeAgy::new();
    let (handler, heard) = hearing();
    let rpc = agy.connect(handler);
    let init = rpc
        .request(
            "initialize",
            json!({ "protocolVersion": 1, "clientCapabilities": {} }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(init["protocolVersion"], json!(1));
    let made = rpc
        .request("session/new", json!({ "cwd": "/w", "mcpServers": [] }), None)
        .await
        .unwrap();
    let sid = made["sessionId"].as_str().unwrap().to_string();
    until(|| heard.lock().unwrap().len() >= 2).await;
    assert!(matches!(&heard.lock().unwrap()[0], Incoming::Notification { method, .. } if method == "session/update"));

    // A permission: the request's id is a string, answered as it came.
    let asking = {
        let rpc = rpc.clone();
        let sid = sid.clone();
        tokio::spawn(async move {
            rpc.request(
                "session/prompt",
                json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "権限" }] }),
                None,
            )
            .await
        })
    };
    let ask_id = {
        let mut found = None;
        until(|| {
            found = heard.lock().unwrap().iter().find_map(|m| match m {
                Incoming::Request { id, method, .. } if method == "session/request_permission" => Some(id.clone()),
                _ => None,
            });
            found.is_some()
        })
        .await;
        found.unwrap()
    };
    assert_eq!(ask_id, json!("1"));
    rpc.respond(
        &ask_id,
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } }),
    );
    let done = asking.await.unwrap().unwrap();
    assert_eq!(done["stopReason"], json!("end_turn"));
    assert_eq!(done["usage"]["totalTokens"], json!(19461));
}

/// As the inputs that waited for agy to run are sent (AgySessions::send_waiting), one right after the other: the second
/// comes before the turn of the first has begun.
#[tokio::test]
async fn a_prompt_sent_right_after_another_is_answered_too() {
    let agy = FakeAgy::new();
    let (handler, heard) = hearing();
    let rpc = agy.connect(handler);
    let made = rpc
        .request("session/new", json!({ "cwd": "/w", "mcpServers": [] }), None)
        .await
        .unwrap();
    let prompt = |text: &str| {
        let params = json!({ "sessionId": made["sessionId"], "prompt": [{ "type": "text", "text": text }] });
        rpc.request("session/prompt", params, Some(Duration::from_secs(5)))
    };
    let (first, second) = tokio::join!(prompt("起きて"), prompt("続けて"));
    assert_eq!(first.unwrap()["stopReason"], json!("end_turn"));
    assert_eq!(second.unwrap()["stopReason"], json!("end_turn"));
    let said = format!("{:?}", heard.lock().unwrap());
    assert!(said.contains("応答：起きて") && said.contains("続けて"), "{said}");

    // A later turn that goes on until a prompt comes still waits for one of its own.
    let joining = async {
        until(|| format!("{:?}", heard.lock().unwrap()).contains("書きはじめ。")).await;
        prompt("足して").await
    };
    let (long, joined) = tokio::join!(prompt("長く"), joining);
    assert!(long.is_ok() && joined.is_ok(), "{long:?} {joined:?}");
    let said = format!("{:?}", heard.lock().unwrap());
    assert!(said.contains("足された発言：足して"), "{said}");
}

#[tokio::test]
async fn an_error_is_told_with_its_code_and_a_closed_connection_ends_what_waits() {
    let agy = FakeAgy::new();
    agy.world.lock().unwrap().logged_in = false;
    let (handler, heard) = hearing();
    let rpc = agy.connect(handler);
    let e = rpc
        .request("session/new", json!({ "cwd": "/w", "mcpServers": [] }), None)
        .await
        .unwrap_err();
    assert_eq!(
        e,
        RpcError::Failed {
            message: "Authentication required".into(),
            code: Some(-32000),
            data: None
        }
    );
    let e = rpc
        .request("session/delete", json!({ "sessionId": "x" }), None)
        .await
        .unwrap_err();
    assert!(matches!(e, RpcError::Failed { code: Some(-32601), .. }));

    rpc.close();
    assert!(!rpc.open());
    assert!(matches!(
        rpc.request("initialize", json!({}), None).await,
        Err(RpcError::Closed(_))
    ));
    // Its input closed, the stand-in ends, and so does the connection.
    until(|| agy.world.lock().unwrap().running == 0).await;
    until(|| heard.lock().unwrap().contains(&Incoming::Closed)).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_process_is_spawned_with_its_input_and_output_and_ends_once_its_input_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    // Answers the first request with its id, then echoes nothing until its input closes; writes a line that is not
    // JSON-RPC first, which is left out.
    let script = dir.path().join("agy");
    crate::util::write_program(
        &script,
        "#!/bin/sh\n[ \"$1\" = acp ] || exit 2\necho 'not json'\nread line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"cwd\":\"%s\"}}\\n' \"$(pwd)\"\ncat > /dev/null\necho ended > \"$PWD/ended\"\n",
    );
    let cwd = std::fs::canonicalize(dir.path()).unwrap();
    let (handler, heard) = hearing();
    let env = vec![("PATH".to_string(), std::env::var("PATH").unwrap_or_default())];
    let rpc = AcpRpc::spawn(
        "Antigravity",
        script.to_str().unwrap(),
        &["acp"],
        cwd.to_str().unwrap(),
        &env,
        handler,
    )
    .unwrap();
    let init = rpc
        .request("initialize", json!({}), Some(Duration::from_secs(5)))
        .await
        .unwrap();
    assert_eq!(init["cwd"], json!(cwd.to_str().unwrap()));
    rpc.close();
    until(|| heard.lock().unwrap().contains(&Incoming::Closed)).await;
    until(|| cwd.join("ended").exists()).await;

    let missing = AcpRpc::spawn("Antigravity", "/nonexistent/agy", &["acp"], "/", &env, hearing().0).err();
    assert_eq!(missing.as_deref(), Some("/nonexistent/agy が見つかりません。"));
}

// gasho-daemon that ends (an update) hears what its relay had still to say, and then lets go: on Windows, a pipe has no
// half that closes alone.
#[tokio::test]
async fn what_a_relay_sends_until_it_lets_go_is_heard_by_the_gasho_daemon_that_detaches() {
    let (ours, relay) = gasho_os::ipc::LocalStream::pair().unwrap();
    let (read, write) = ours.into_split();
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let hears = heard.clone();
    let handler: Handler = Arc::new(move |_, m| {
        if let Incoming::Notification { method, .. } = m {
            hears.lock().unwrap().push(method);
        }
    });
    let (rpc, _, reading) = AcpRpc::over_relay("Antigravity", read, write, handler, 1, &[]);
    reading.go();
    tokio::spawn(async move {
        let (read, mut write) = relay.into_split();
        let first = BufReader::new(read).lines().next_line().await;
        assert!(matches!(&first, Ok(Some(l)) if l.contains("detach")), "{first:?}");
        for said in ["one", "two"] {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let line = format!("{}\n", json!({ "jsonrpc": "2.0", "method": said, "params": {} }));
            let _ = write.write_all(line.as_bytes()).await;
        }
        let _ = write.shutdown().await;
    });
    rpc.detach().await;
    assert_eq!(*heard.lock().unwrap(), ["one", "two"]);
}
