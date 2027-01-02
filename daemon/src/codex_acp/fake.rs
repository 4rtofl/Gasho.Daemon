// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A stand-in for codex-acp (@agentclientprotocol/codex-acp 2.16.1), in this process: what it says has the shapes of
// the real one's source (its src/CodexAcpServer.ts, ModelConfigOption.ts, permissions/options.ts, the reporters of
// src/tool-calls/ and src/subagents/, docs/session-options.md and docs/subagent-sessions.md). Never the real codex-acp:
// it is not to be run by tests. One connection is one process of codex-acp, which runs every session of one account;
// what it keeps of the conversations (World) outlives the connection, as Codex's rollouts do.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::acp_rpc::{AcpRpc, Handler};

/// The models of the stand-in's catalog: (id, display name as codex-acp makes it, efforts, default effort).
pub(crate) const MODELS: [(&str, &str, &[&str], &str); 2] = [
    (
        "gpt-5.2-codex",
        "5.2 Codex",
        &["low", "medium", "high", "xhigh"],
        "medium",
    ),
    ("gpt-5.1-mini", "5.1 Mini", &["medium", "high"], "medium"),
];

/// The version `codex-acp --version` prints.
pub(crate) const VERSION_LINE: &str = "@agentclientprotocol/codex-acp 2.16.1";

/// The page and the one-time code of a device-code login (chat-gpt-device-code), as codex-acp's URL elicitation gives
/// them: the code only in its message (CodexAcpClient.authenticateWithChatGptDeviceCode).
pub(crate) const DEVICE_URL: &str = "https://auth.openai.com/codex/device";
pub(crate) const DEVICE_CODE: &str = "ABCD-1234";

/// The modes of the stand-in (the options of its select "mode").
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Modes {
    /// Those of 2.16.1.
    #[default]
    Three,
    /// Those of 2.18.0, for a person with a permission profile of their own (src/permissions/options.ts): in groups, with
    /// "workspace-write" and the profile, and Codex's Plan in a select of its own.
    Grouped,
    /// Plan is one of them, as agy has it.
    WithPlan,
}

impl Modes {
    fn options(self) -> Value {
        let read_only = json!({ "value": "read-only", "name": "Read Only" });
        let agent = json!({ "value": "agent", "name": "Auto review" });
        let full = json!({ "value": "agent-full-access", "name": "Full Access" });
        match self {
            Modes::Three => json!([read_only, agent, full]),
            Modes::WithPlan => json!([read_only, agent, full, { "value": "plan", "name": "Plan" }]),
            Modes::Grouped => json!([
                { "group": "sandbox-modes", "name": "Sandbox modes", "options":
                    [full, agent, { "value": "workspace-write", "name": "Workspace Write" }, read_only] },
                { "group": "permission-profiles", "name": "Permission profiles", "options":
                    [{ "value": "permission-profile:custom", "name": "custom" }] },
            ]),
        }
    }

    fn has(self, mode: &str) -> bool {
        let options = self.options();
        let all = options.as_array().unwrap().iter();
        all.flat_map(|o| match o.get("options").and_then(Value::as_array) {
            Some(grouped) => grouped.clone(),
            None => vec![o.clone()],
        })
        .any(|o| str_of(&o, &["value"]) == Some(mode))
    }
}

/// A conversation (a thread of Codex) the stand-in keeps.
#[derive(Clone, Debug, Default)]
pub(crate) struct FakeThread {
    pub cwd: String,
    /// What was said: (user or agent, text), and other updates ("update", its JSON).
    pub said: Vec<(&'static str, String)>,
    pub model: String,
    pub effort: String,
    /// The mode it was put in (configOptions' "mode"); codex-acp opens a session in "agent".
    pub mode: Option<String>,
    /// It is in Plan (configOptions' "collaboration_mode"); codex-acp opens a session out of it.
    pub plan: bool,
    /// The text of session/new's (or session/load's) systemPrompt.
    pub system_prompt: Option<String>,
    /// session/new's (or session/load's) mcpServers.
    pub mcp_servers: Value,
    /// Its title (session/set_title, or as Codex named it), as session/list and the replays give it.
    pub title: Option<String>,
    /// When it was last written (session/list's updatedAt).
    pub updated_at: String,
}

#[derive(Default)]
pub(crate) struct World {
    pub logged_in: bool,
    /// The ChatGPT account it is logged in with: its email address, and its plan as Codex names it ("plus"), which
    /// auth/status tells in its label ("ChatGPT Plus", AuthStatusMeta.ts).
    pub email: String,
    pub plan: String,
    /// auth/status answers "unknown" (a check slower than 100 ms) and tells the state in auth/status_update after;
    /// `never_status`: it never tells it.
    pub slow_status: bool,
    pub never_status: bool,
    /// What quota/status answers: its snapshot (`pools`), or an error without one.
    pub quota: Option<Value>,
    /// The device-code login waiting for the person: it ends logged in once `approve_login` is called.
    login: Option<Arc<Notify>>,
    /// An approval given before the login waited for it.
    approved: bool,
    /// The connections open, to tell what codex-acp tells every client (quota/status_update).
    outs: Vec<mpsc::UnboundedSender<String>>,
    /// initialize leaves sessionCapabilities.close out (the stand-in then refuses session/close).
    pub without_close: bool,
    /// initialize leaves sessionCapabilities.options out (as for JetBrains 2026.1).
    pub without_options: bool,
    /// Every session/set_config_option is answered with this error.
    pub refuse_config: Option<Value>,
    /// The modes it offers.
    pub modes: Modes,
    /// Being put in this mode is refused.
    pub refuse_mode: Option<String>,
    /// Being put in a mode is answered once this is notified.
    pub mode_gate: Option<Arc<Notify>>,
    /// A conversation loaded again is in the mode a new one is in, not in the one it was last in.
    pub forgets_modes: bool,
    /// What an option was set to is told in an update too, before the answer, as 2.18.0 does (reportSessionConfigChange);
    /// and of a fork, what it was made with.
    pub tells_options: bool,
    /// The processes started, and those still running.
    pub started: usize,
    pub running: usize,
    /// Every message received, in the order received.
    pub received: Vec<Value>,
    /// The environment of the process each of them came over (connect_with), as `received` is ordered.
    pub received_env: Vec<Vec<(String, String)>>,
    pub threads: IndexMap<String, FakeThread>,
    /// The sessions closed with session/close.
    pub closed: Vec<String>,
    /// What the client answered to the stand-in's requests, in order.
    pub answers: Vec<Value>,
    /// The sessions forked (session/fork): (the source, the copy).
    pub forked: Vec<(String, String)>,
    /// What the turns of "区切り" wait for, after their first words (release).
    pub gate: Arc<Notify>,
    next: u64,
}

#[derive(Clone)]
pub(crate) struct FakeCodexAcp {
    pub world: Arc<Mutex<World>>,
}

/// One process of the stand-in.
struct Conn {
    world: Arc<Mutex<World>>,
    out: mpsc::UnboundedSender<String>,
    asks: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    next_ask: AtomicU64,
    /// What the client said it takes in initialize.
    forms: Mutex<bool>,
    urls: Mutex<bool>,
    subagents: Mutex<bool>,
    compaction: Mutex<bool>,
    /// Session cursors (clientCapabilities.session.cursors): the positions before the turns and the end of the session.
    cursors: Mutex<bool>,
    /// The sessions open in this process (new or loaded, not closed).
    open: Mutex<HashSet<String>>,
    /// The prompt being answered in each session (its request id), and how to cancel it.
    active: Mutex<HashMap<String, Value>>,
    cancel: Mutex<HashMap<String, Arc<Notify>>>,
}

impl FakeCodexAcp {
    pub fn new() -> FakeCodexAcp {
        FakeCodexAcp {
            world: Arc::new(Mutex::new(World {
                logged_in: true,
                email: "codex@example.com".into(),
                plan: "plus".into(),
                ..World::default()
            })),
        }
    }

    /// The person finished the device-code login on its page: Codex is logged in.
    #[cfg(unix)]
    pub fn approve_login(&self) {
        let mut w = self.world.lock().unwrap();
        match w.login.take() {
            Some(n) => n.notify_one(),
            None => w.approved = true,
        }
    }

    /// Tells every open connection `method` (quota/status_update, auth/status_update), as codex-acp tells its clients.
    #[cfg(unix)]
    pub fn notify(&self, method: &str, params: Value) {
        let line = format!("{}\n", json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        self.world.lock().unwrap().outs.retain(|o| o.send(line.clone()).is_ok());
    }

    /// The quota of a plan with a five-hour and a weekly window, `used` of the first used, as codex-acp's
    /// AccountQuota.ts makes it of Codex's rate limits.
    #[cfg(unix)]
    pub fn quota_of(used: f64) -> Value {
        json!({ "pools": [
            { "poolId": "codex", "meters": [
                { "meterId": "primary", "usedPercent": used, "window": "PT5H", "label": "5h limit",
                  "resetsAt": "2026-12-20T18:00:00.000Z" },
                { "meterId": "secondary", "usedPercent": 3, "window": "P7D", "label": "Weekly limit" },
            ] },
            { "poolId": "codex_other", "label": "Other", "meters": [{ "meterId": "primary", "usedPercent": 90, "window": "PT5H" }] },
            { "poolId": "credits", "label": "Credits", "state": "available", "meters": [{ "meterId": "balance", "unit": "credits", "remaining": 10 }] },
        ] })
    }

    /// Starts a process of the stand-in, and connects to it.
    pub fn connect(&self, handler: Handler) -> Arc<AcpRpc> {
        self.connect_with(handler, &[])
    }

    /// A process of the stand-in started with the environment `env`: what comes over it is kept with it (envs_of).
    pub fn connect_with(&self, handler: Handler, env: &[(String, String)]) -> Arc<AcpRpc> {
        let (read, write) = self.process(env.to_vec());
        AcpRpc::over(read, write, handler)
    }

    /// The same, as a relay starts it: its output and its input.
    pub fn process(
        &self,
        env: Vec<(String, String)>,
    ) -> (
        tokio::io::ReadHalf<tokio::io::DuplexStream>,
        tokio::io::WriteHalf<tokio::io::DuplexStream>,
    ) {
        let (client, agent) = tokio::io::duplex(1 << 20);
        let (client_read, client_write) = tokio::io::split(client);
        let (agent_read, mut agent_write) = tokio::io::split(agent);
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let (end_tx, mut end_rx) = oneshot::channel::<()>();
        {
            let mut w = self.world.lock().unwrap();
            w.started += 1;
            w.running += 1;
        }
        self.world.lock().unwrap().outs.push(tx.clone());
        let conn = Arc::new(Conn {
            world: self.world.clone(),
            out: tx,
            asks: Mutex::default(),
            next_ask: AtomicU64::new(0),
            forms: Mutex::new(false),
            urls: Mutex::new(false),
            subagents: Mutex::new(false),
            compaction: Mutex::new(false),
            cursors: Mutex::new(false),
            open: Mutex::default(),
            active: Mutex::default(),
            cancel: Mutex::default(),
        });
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    line = rx.recv() => match line {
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
                {
                    let mut w = world.lock().unwrap();
                    w.received.push(m.clone());
                    w.received_env.push(env.clone());
                }
                on_message(&conn, m);
            }
            // Its input closed: codex-acp stops its app-server and ends.
            world.lock().unwrap().running -= 1;
            let _ = end_tx.send(());
            drop(conn);
        });
        (client_read, client_write)
    }

    /// Lets the turns of "区切り" go on past what they wrote first.
    pub fn release(&self) {
        self.world.lock().unwrap().gate.notify_one();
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

    /// The environments of the processes the messages of `method` came over, in order.
    pub fn envs_of(&self, method: &str) -> Vec<Vec<(String, String)>> {
        let w = self.world.lock().unwrap();
        w.received
            .iter()
            .zip(&w.received_env)
            .filter(|(m, _)| m.get("method").and_then(Value::as_str) == Some(method))
            .map(|(_, env)| env.clone())
            .collect()
    }

    /// The params of the requests of `method`, in order.
    pub fn params(&self, method: &str) -> Vec<Value> {
        self.received(method)
            .into_iter()
            .map(|m| m.get("params").cloned().unwrap_or(Value::Null))
            .collect()
    }

    pub fn thread(&self, id: &str) -> Option<FakeThread> {
        self.world.lock().unwrap().threads.get(id).cloned()
    }

    /// A thread of Codex in its CODEX_HOME that no session of Gasho has: one started outside Gasho, or over the
    /// app-server. `said`: (user or agent, text).
    pub fn add_thread(
        &self,
        id: &str,
        cwd: &str,
        title: Option<&str>,
        updated_at: &str,
        said: &[(&'static str, &str)],
    ) {
        self.world.lock().unwrap().threads.insert(
            id.into(),
            FakeThread {
                cwd: cwd.into(),
                said: said.iter().map(|(r, t)| (*r, t.to_string())).collect(),
                model: MODELS[0].0.into(),
                effort: MODELS[0].3.into(),
                title: title.map(String::from),
                updated_at: updated_at.into(),
                ..FakeThread::default()
            },
        );
    }

    /// Another client puts a conversation in `mode`: its configOptions then.
    pub fn put_elsewhere(&self, id: &str, mode: &str) -> Value {
        let mut w = self.world.lock().unwrap();
        let modes = w.modes;
        let t = w.threads.get_mut(id).unwrap();
        t.mode = Some(mode.into());
        config_of(&t.model, &t.effort, modes, t.mode.as_deref(), t.plan)
    }

    /// A turn of the thread `id` that went on elsewhere (over the app-server, or in Codex's own client).
    pub fn said_elsewhere(&self, id: &str, user: &str, agent: &str) {
        let mut w = self.world.lock().unwrap();
        let t = w.threads.get_mut(id).unwrap();
        t.said.push(("user", user.into()));
        t.said.push(("agent", agent.into()));
    }
}

/// The id of the `n`-th turn (from 1) of a thread: Codex keeps it, so it is the same live and in every replay.
fn turn_id(n: usize) -> String {
    format!("turn-{n}")
}

/// What was said through the turn `cursor` names (session-cursors.md): `before:<turn>` is every turn before it,
/// `after:<turn>` every turn through it. None for a cursor of no turn the thread has, or for the first turn's.
fn said_at(said: &[(&'static str, String)], cursor: &str) -> Option<Vec<(&'static str, String)>> {
    let turns = said.iter().filter(|(r, _)| *r == "user").count();
    let number = |id: &str| (1..=turns).find(|n| turn_id(*n) == id);
    // The index of the user message that starts the turn n (n = turns + 1: the end).
    let start = |n: usize| {
        said.iter()
            .enumerate()
            .filter(|(_, (r, _))| *r == "user")
            .nth(n - 1)
            .map_or(said.len(), |(i, _)| i)
    };
    if let Some(id) = cursor.strip_prefix("before:") {
        let n = number(id).filter(|n| *n > 1)?;
        return Some(said[..start(n)].to_vec());
    }
    let n = number(cursor.strip_prefix("after:")?)?;
    Some(said[..start(n + 1)].to_vec())
}

fn str_of<'a>(m: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut v = m;
    for k in path {
        v = v.get(k)?;
    }
    v.as_str()
}

fn model_of(id: &str) -> Option<(&'static str, &'static str, &'static [&'static str], &'static str)> {
    MODELS.iter().find(|m| m.0 == id).copied()
}

/// configOptions as codex-acp gives them for a thread on `model` at `effort`, in `mode` of `modes` (and in Plan).
fn config_of(model: &str, effort: &str, modes: Modes, mode: Option<&str>, plan: bool) -> Value {
    let models: Vec<Value> = MODELS
        .iter()
        .map(|(id, name, _, _)| json!({ "value": id, "name": name, "description": null }))
        .collect();
    let efforts: Vec<Value> = model_of(model)
        .map(|m| m.2)
        .unwrap_or_default()
        .iter()
        .map(|e| json!({ "value": e, "name": capital(e), "description": null }))
        .collect();
    let mut config = json!([
        { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": mode.unwrap_or("agent"),
          "options": modes.options() },
        { "id": "model", "name": "Model", "description": "Model Codex uses for the session", "category": "model",
          "type": "select", "currentValue": model, "options": models },
        { "id": "reasoning_effort", "name": "Reasoning effort", "description": "How much reasoning effort the model should use",
          "category": "thought_level", "type": "select", "currentValue": effort, "options": efforts },
    ]);
    if modes == Modes::Grouped {
        config.as_array_mut().unwrap().push(json!({
            "id": "collaboration_mode", "name": "Collaboration mode", "category": "collaboration_mode", "type": "select",
            "currentValue": if plan { "plan" } else { "default" },
            "options": [{ "value": "default", "name": "Default" }, { "value": "plan", "name": "Plan" }],
        }));
    }
    config
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The text of a systemPrompt (append mode, text blocks), as codex-acp's clientSystemPromptText reads it.
fn system_prompt_of(p: &Value) -> Option<String> {
    let sp = p.get("systemPrompt").filter(|v| !v.is_null())?;
    let blocks = sp.get("content")?.as_array()?;
    Some(
        blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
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

    /// Asks the client: codex-acp's ids are numbers of its own.
    async fn ask(&self, method: &str, params: Value) -> Value {
        let n = self.next_ask.fetch_add(1, Ordering::SeqCst);
        let id = n.to_string();
        let (tx, rx) = oneshot::channel();
        self.asks.lock().unwrap().insert(id.clone(), tx);
        self.send(json!({ "id": n, "method": method, "params": params }));
        let answer = rx.await.unwrap_or(Value::Null);
        self.world.lock().unwrap().answers.push(answer.clone());
        answer
    }

    /// What auth/status (and auth/status_update) says: authenticated, with the account's label and email address.
    fn status(&self) -> Value {
        let w = self.world.lock().unwrap();
        if w.logged_in {
            json!({ "state": "authenticated", "accounts": [
                { "label": format!("ChatGPT {}", capital(&w.plan)), "active": true, "email": w.email },
            ] })
        } else {
            json!({ "state": "unauthenticated" })
        }
    }

    fn config(&self, session: &str) -> Value {
        let w = self.world.lock().unwrap();
        let t = &w.threads[session];
        config_of(&t.model, &t.effort, w.modes, t.mode.as_deref(), t.plan)
    }

    /// Applies initial configOptions in order; an unknown option or a stale value is skipped.
    fn apply(&self, session: &str, entries: Option<&Value>) {
        let mut w = self.world.lock().unwrap();
        let modes = w.modes;
        let t = w.threads.get_mut(session).unwrap();
        for e in entries.and_then(Value::as_array).into_iter().flatten() {
            let (Some(config), Some(value)) = (str_of(e, &["configId"]), str_of(e, &["value"])) else {
                continue;
            };
            set_option(t, modes, config, value);
        }
    }

    /// Answers session/set_config_option.
    fn set_config_option(&self, id: &Value, session: &str, config: &str, value: &str) {
        let ok = {
            let mut w = self.world.lock().unwrap();
            let modes = w.modes;
            let refused = config == "mode" && w.refuse_mode.as_deref() == Some(value);
            match w.threads.get_mut(session) {
                Some(t) if !refused => set_option(t, modes, config, value),
                _ => false,
            }
        };
        if !ok {
            return self.error(id, -32602, "Invalid params");
        }
        self.tell_options(session);
        self.result(id, json!({ "configOptions": self.config(session) }));
    }

    /// Gives a conversation again, as codex-acp replays one (session/load and _session/read): each message under its
    /// item's id; with `cursors`, the position before each turn but the first, right after its first message, and the
    /// end of the session after the last; then its title.
    fn replay(&self, session: &str, said: &[(&'static str, String)], title: Option<&str>, cursors: bool) {
        let mut turns = 0;
        for (i, (role, text)) in said.iter().enumerate() {
            if *role == "update" {
                self.update(session, serde_json::from_str(text).unwrap());
                continue;
            }
            let kind = if *role == "user" {
                "user_message_chunk"
            } else {
                "agent_message_chunk"
            };
            self.update(
                session,
                json!({ "sessionUpdate": kind, "messageId": format!("item-{i}"), "content": { "type": "text", "text": text } }),
            );
            if *role == "user" {
                turns += 1;
                if cursors && turns > 1 {
                    self.update(
                        session,
                        json!({ "sessionUpdate": "cursor_update", "cursorId": format!("before:{}", turn_id(turns)), "capabilities": { "fork": {} } }),
                    );
                }
            }
        }
        if cursors && turns > 0 {
            self.update(
                session,
                json!({ "sessionUpdate": "cursor_update", "cursorId": format!("after:{}", turn_id(turns)), "capabilities": { "fork": {} } }),
            );
        }
        if let Some(t) = title {
            self.update(session, json!({ "sessionUpdate": "session_info_update", "title": t }));
        }
    }

    /// What a session's options are now, when it tells of them by itself (World::tells_options).
    fn tell_options(&self, session: &str) {
        if self.world.lock().unwrap().tells_options {
            let config = self.config(session);
            self.update(
                session,
                json!({ "sessionUpdate": "config_option_update", "configOptions": config }),
            );
        }
    }

    /// What follows a session's setup: its commands.
    fn after_setup(&self, session: &str) {
        self.update(
            session,
            json!({ "sessionUpdate": "available_commands_update", "availableCommands": [
                { "name": "compact", "description": "Summarize the conversation to free up context" },
                { "name": "review", "description": "Review the current changes" },
                { "name": "my-skill", "description": "A skill of the person's" },
            ] }),
        );
    }
}

/// Sets an option of a thread; false when it is not one (or not a value of it).
fn set_option(t: &mut FakeThread, modes: Modes, config: &str, value: &str) -> bool {
    match config {
        "model" => match model_of(value) {
            Some(m) => {
                if !m.2.contains(&t.effort.as_str()) {
                    t.effort = m.3.into();
                }
                t.model = value.into();
                true
            }
            None => false,
        },
        "reasoning_effort" if model_of(&t.model).is_some_and(|m| m.2.contains(&value)) => {
            t.effort = value.into();
            true
        }
        "mode" if modes.has(value) => {
            t.mode = Some(value.into());
            true
        }
        "collaboration_mode" if modes == Modes::Grouped && matches!(value, "default" | "plan") => {
            t.plan = value == "plan";
            true
        }
        _ => false,
    }
}

fn on_message(conn: &Arc<Conn>, m: Value) {
    let id = m.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = m.get("method").and_then(Value::as_str) else {
        let key = match &id {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return,
        };
        if let Some(tx) = conn.asks.lock().unwrap().remove(&key) {
            let _ = tx.send(m.get("result").cloned().unwrap_or(Value::Null));
        }
        return;
    };
    let p = m.get("params").cloned().unwrap_or(json!({}));
    let session = str_of(&p, &["sessionId"]).unwrap_or("").to_string();
    match method {
        "initialize" => {
            *conn.forms.lock().unwrap() = p.pointer("/clientCapabilities/elicitation/form").is_some();
            let urls = p.pointer("/clientCapabilities/elicitation/url").is_some();
            *conn.urls.lock().unwrap() = urls;
            *conn.subagents.lock().unwrap() = p.pointer("/clientCapabilities/subagents").is_some_and(Value::is_object);
            *conn.compaction.lock().unwrap() = p
                .pointer("/clientCapabilities/session/compaction")
                .is_some_and(Value::is_object);
            *conn.cursors.lock().unwrap() = p
                .pointer("/clientCapabilities/session/cursors")
                .is_some_and(Value::is_object);
            let (without_close, without_options) = {
                let w = conn.world.lock().unwrap();
                (w.without_close, w.without_options)
            };
            let mut caps = json!({ "resume": {}, "list": {}, "delete": {}, "fork": {}, "title": {}, "additionalDirectories": {}, "systemPrompt": {} });
            if !without_close {
                caps["close"] = json!({});
            }
            if !without_options {
                caps["options"] = json!({});
            }
            conn.result(
                &id,
                json!({
                    "protocolVersion": 1,
                    "agentInfo": { "name": "@agentclientprotocol/codex-acp", "title": "Codex", "version": "2.16.1" },
                    "agentCapabilities": {
                        "auth": { "logout": {}, "status": {} },
                        "quota": {},
                        "loadSession": true,
                        "promptCapabilities": { "embeddedContext": true, "image": true },
                        "sessionCapabilities": caps,
                        "mcpCapabilities": { "http": true, "sse": false },
                    },
                    "authMethods": if urls {
                        json!([{ "id": "chat-gpt", "name": "Login with ChatGPT" }, { "id": "chat-gpt-device-code", "name": "Login with a device code" }])
                    } else {
                        json!([{ "id": "chat-gpt", "name": "Login with ChatGPT" }])
                    },
                }),
            );
        }
        "auth/status" => {
            let (slow, never) = {
                let w = conn.world.lock().unwrap();
                (w.slow_status, w.never_status)
            };
            if slow || never {
                conn.result(&id, json!({ "state": "unknown" }));
                if !never {
                    let status = conn.status();
                    conn.send(json!({ "method": "auth/status_update", "params": status }));
                }
                return;
            }
            conn.result(&id, conn.status());
        }
        "authenticate" => {
            if str_of(&p, &["methodId"]) != Some("chat-gpt-device-code") {
                return conn.error(&id, -32602, "Unknown authentication method");
            }
            if !*conn.urls.lock().unwrap() {
                return conn.error(
                    &id,
                    -32600,
                    "Device code authentication requires URL elicitation support",
                );
            }
            if conn.world.lock().unwrap().logged_in {
                return conn.result(&id, json!({}));
            }
            let gate = Arc::new(Notify::new());
            conn.cancel.lock().unwrap().insert(format!("auth:{id}"), gate.clone());
            let conn = conn.clone();
            tokio::spawn(async move { device_login(conn, id, gate).await });
        }
        "$/cancel_request" => {
            let key = match p.get("requestId") {
                Some(Value::Number(n)) => n.to_string(),
                Some(Value::String(s)) => s.clone(),
                _ => return,
            };
            if let Some(n) = conn.cancel.lock().unwrap().get(&format!("auth:{key}")) {
                n.notify_one();
            }
        }
        "logout" => {
            conn.world.lock().unwrap().logged_in = false;
            conn.result(&id, json!({}));
            let status = conn.status();
            conn.send(json!({ "method": "auth/status_update", "params": status }));
        }
        "quota/status" => {
            let quota = conn.world.lock().unwrap().quota.clone();
            match quota {
                Some(q) => conn.result(&id, q),
                None => conn.error(&id, -32603, "Codex returned an incomplete rate-limit response"),
            }
        }
        "session/options" => {
            let (model, _, _, effort) = MODELS[0];
            let modes = conn.world.lock().unwrap().modes;
            conn.result(
                &id,
                json!({ "configOptions": config_of(model, effort, modes, None, false) }),
            );
        }
        "session/new" => {
            if !conn.world.lock().unwrap().logged_in {
                return conn.error(&id, -32000, "Authentication required");
            }
            let sid = {
                let mut w = conn.world.lock().unwrap();
                w.next += 1;
                let sid = format!("019b0000-0000-7000-8000-{:012}", w.next);
                w.threads.insert(
                    sid.clone(),
                    FakeThread {
                        cwd: str_of(&p, &["cwd"]).unwrap_or("").into(),
                        model: MODELS[0].0.into(),
                        effort: MODELS[0].3.into(),
                        system_prompt: system_prompt_of(&p),
                        mcp_servers: p.get("mcpServers").cloned().unwrap_or(json!([])),
                        ..FakeThread::default()
                    },
                );
                sid
            };
            conn.open.lock().unwrap().insert(sid.clone());
            conn.apply(&sid, p.get("configOptions"));
            conn.result(&id, json!({ "sessionId": sid, "configOptions": conn.config(&sid) }));
            conn.after_setup(&sid);
        }
        "session/load" => {
            let said = {
                let mut w = conn.world.lock().unwrap();
                let forgets = w.forgets_modes;
                let Some(t) = w.threads.get_mut(&session) else {
                    drop(w);
                    return conn.error(&id, -32002, &format!("Session not found: {session}"));
                };
                if forgets {
                    t.mode = None;
                }
                t.plan = false;
                if let Some(sp) = system_prompt_of(&p) {
                    t.system_prompt = Some(sp);
                }
                t.mcp_servers = p.get("mcpServers").cloned().unwrap_or(json!([]));
                (t.said.clone(), t.title.clone())
            };
            // The conversation is replayed before the answer.
            let cursors = *conn.cursors.lock().unwrap();
            conn.replay(&session, &said.0, said.1.as_deref(), cursors);
            conn.open.lock().unwrap().insert(session.clone());
            conn.apply(&session, p.get("configOptions"));
            conn.result(&id, json!({ "configOptions": conn.config(&session) }));
            conn.after_setup(&session);
        }
        "session/list" => {
            let cwd = str_of(&p, &["cwd"]);
            let w = conn.world.lock().unwrap();
            let sessions: Vec<Value> = w
                .threads
                .iter()
                .rev()
                .filter(|(_, t)| cwd.is_none_or(|c| c == t.cwd))
                .map(|(id, t)| {
                    // Codex's preview when the thread has no name: its first message.
                    let first = t.said.iter().find(|(r, _)| *r == "user").map(|(_, t)| t.clone());
                    json!({ "sessionId": id, "cwd": t.cwd, "title": t.title.clone().or(first), "updatedAt": t.updated_at })
                })
                .collect();
            drop(w);
            conn.result(&id, json!({ "sessions": sessions, "nextCursor": null }));
        }
        "_session/read" => {
            if conn.open.lock().unwrap().contains(&session) {
                return conn.send(
                    json!({ "id": id, "error": { "code": -32600, "message": "Invalid request",
                    "data": { "reason": "session_already_open" } } }),
                );
            }
            let Some(t) = conn.world.lock().unwrap().threads.get(&session).cloned() else {
                return conn.error(&id, -32002, &format!("Session not found: {session}"));
            };
            // As session/load replays it, without opening it (and without cursors: a read from the start was not asked).
            conn.replay(&session, &t.said, t.title.as_deref(), false);
            conn.result(&id, json!({}));
        }
        "session/fork" => {
            let Some(source) = conn.world.lock().unwrap().threads.get(&session).cloned() else {
                return conn.error(&id, -32002, &format!("Session not found: {session}"));
            };
            let said = match str_of(&p, &["cursorId"]) {
                Some(c) => match said_at(&source.said, c) {
                    Some(s) => s,
                    None => return conn.error(&id, -32602, "Invalid params"),
                },
                None => source.said.clone(),
            };
            let sid = {
                let mut w = conn.world.lock().unwrap();
                w.next += 1;
                let sid = format!("019b0000-0000-7000-8000-{:012}", w.next);
                w.threads.insert(
                    sid.clone(),
                    FakeThread {
                        cwd: str_of(&p, &["cwd"]).map_or(source.cwd.clone(), String::from),
                        said,
                        system_prompt: system_prompt_of(&p),
                        mcp_servers: p.get("mcpServers").cloned().unwrap_or(json!([])),
                        title: None,
                        mode: None,
                        plan: false,
                        ..source
                    },
                );
                w.forked.push((session.clone(), sid.clone()));
                sid
            };
            conn.open.lock().unwrap().insert(sid.clone());
            conn.tell_options(&sid);
            conn.result(&id, json!({ "sessionId": sid, "configOptions": conn.config(&sid) }));
            conn.after_setup(&sid);
        }
        "session/set_title" => {
            let title = str_of(&p, &["title"])
                .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|t| !t.is_empty());
            let Some(title) = title else {
                return conn.error(&id, -32602, "Invalid params");
            };
            {
                let mut w = conn.world.lock().unwrap();
                let Some(t) = w.threads.get_mut(&session) else {
                    drop(w);
                    return conn.error(&id, -32002, &format!("Session not found: {session}"));
                };
                t.title = Some(title.clone());
            }
            if conn.open.lock().unwrap().contains(&session) {
                conn.update(
                    &session,
                    json!({ "sessionUpdate": "session_info_update", "title": title }),
                );
            }
            conn.result(&id, json!({ "title": title }));
        }
        "session/close" => {
            if conn.world.lock().unwrap().without_close {
                return conn.error(&id, -32601, "Method not found: session/close");
            }
            conn.open.lock().unwrap().remove(&session);
            conn.world.lock().unwrap().closed.push(session);
            conn.result(&id, json!({}));
        }
        "session/set_config_option" => {
            let value = str_of(&p, &["value"]).unwrap_or("").to_string();
            let config = str_of(&p, &["configId"]).unwrap_or("").to_string();
            let (refusal, gate) = {
                let w = conn.world.lock().unwrap();
                (w.refuse_config.clone(), w.mode_gate.clone())
            };
            if let Some(error) = refusal {
                return conn.send(json!({ "id": id, "error": error }));
            }
            let Some(gate) = gate.filter(|_| config == "mode") else {
                return conn.set_config_option(&id, &session, &config, &value);
            };
            let conn = conn.clone();
            tokio::spawn(async move {
                gate.notified().await;
                conn.set_config_option(&id, &session, &config, &value);
            });
        }
        "session/cancel" => {
            if let Some(n) = conn.cancel.lock().unwrap().get(&session) {
                n.notify_one();
            }
        }
        "session/prompt" => {
            if !conn.open.lock().unwrap().contains(&session) {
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
            conn.active.lock().unwrap().insert(session.clone(), id.clone());
            let gate = Arc::new(Notify::new());
            conn.cancel.lock().unwrap().insert(session.clone(), gate.clone());
            let conn = conn.clone();
            tokio::spawn(async move { turn(conn, id, session, text, p, gate).await });
        }
        _ => conn.error(&id, -32601, &format!("Method not found: {method}")),
    }
}

/// A device-code login: the page and the code go to the client as a URL elicitation scoped to the request; once the
/// client accepted it, the login waits for the person (approve_login), or for the client to cancel the request.
async fn device_login(conn: Arc<Conn>, id: Value, cancelled: Arc<Notify>) {
    let answer = conn
        .ask(
            "elicitation/create",
            json!({ "mode": "url", "requestId": id, "elicitationId": "L1", "url": DEVICE_URL,
                    "message": format!("Sign in to ChatGPT and enter this code: {DEVICE_CODE}") }),
        )
        .await;
    let complete = || conn.send(json!({ "method": "elicitation/complete", "params": { "elicitationId": "L1" } }));
    if answer.get("action").and_then(Value::as_str) != Some("accept") {
        complete();
        return conn.error(&id, -32000, "Sign-in did not complete");
    }
    let approved = Arc::new(Notify::new());
    {
        let mut w = conn.world.lock().unwrap();
        if std::mem::take(&mut w.approved) {
            approved.notify_one();
        } else {
            w.login = Some(approved.clone());
        }
    }
    tokio::select! {
        _ = approved.notified() => {
            conn.world.lock().unwrap().logged_in = true;
            complete();
            conn.result(&id, json!({}));
            let status = conn.status();
            conn.send(json!({ "method": "auth/status_update", "params": status }));
        }
        _ = cancelled.notified() => {
            conn.world.lock().unwrap().login = None;
            complete();
            conn.error(&id, -32800, "Request cancelled");
        }
    }
}

/// An MCP tool's call as codex-acp 2.16.1 tells it (McpToolReporter).
fn mcp_call(call_id: &str, server: &str, tool: &str) -> Value {
    json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "kind": "execute",
        "title": format!("{server}: {tool}"), "status": "in_progress",
        "rawInput": { "server": server, "tool": tool, "arguments": { "path": "/w/a.txt", "force": true } },
        "_meta": { "is_mcp_tool_call": true } })
}

/// The call of an MCP tool's approval (ElicitationReporter): nothing of what it does.
fn mcp_asked(call_id: &str) -> Value {
    json!({ "toolCallId": call_id, "kind": "execute", "status": "pending" })
}

fn mcp_options() -> Vec<Value> {
    vec![
        json!({ "optionId": "allow_once", "name": "Allow", "kind": "allow_once" }),
        json!({ "optionId": "allow_session", "name": "Allow for this session", "kind": "allow_always" }),
        json!({ "optionId": "allow_always", "name": "Always allow", "kind": "allow_always" }),
        json!({ "optionId": "cancel", "name": "Cancel", "kind": "reject_once" }),
    ]
}

/// A file change as codex-acp 2.16.1 tells it as it starts (FileChangeReporter): its diffs and paths.
fn edit_call(call_id: &str) -> Value {
    json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "kind": "edit", "title": "Editing files",
        "status": "in_progress", "locations": [{ "path": "/w/a.rs" }, { "path": "/w/b.rs" }],
        "content": [
            { "type": "diff", "path": "/w/a.rs", "oldText": "old line\n", "newText": "new line\n",
              "_meta": { "kind": "update" } },
            { "type": "diff", "path": "/w/b.rs", "oldText": null, "newText": "added line\n",
              "_meta": { "kind": "add" } },
        ] })
}

/// Answers a prompt. What it does depends on its text: "権限" runs a command it asks for, "質問" asks a question as a
/// form, "長く" writes until it is cancelled, "サブエージェント" starts a subagent, "検索" searches the Web (as codex-acp
/// 2.16.1's WebSearchReporter tells one: what it searches for is known once it has), "/compact" compacts.
async fn turn(conn: Arc<Conn>, id: Value, session: String, text: String, params: Value, cancel: Arc<Notify>) {
    conn.world
        .lock()
        .unwrap()
        .threads
        .get_mut(&session)
        .unwrap()
        .said
        .push(("user", text.clone()));
    let finish = |reply: String, stop: &str| {
        if !reply.is_empty() {
            conn.chunk(&session, "agent_message_chunk", &reply);
            let mut w = conn.world.lock().unwrap();
            w.threads.get_mut(&session).unwrap().said.push(("agent", reply));
        }
        conn.update(
            &session,
            json!({ "sessionUpdate": "usage_update", "used": 25840, "size": 258400 }),
        );
        // The end of the session, before the answer (v1).
        if *conn.cursors.lock().unwrap() {
            let turns = conn.world.lock().unwrap().threads[&session]
                .said
                .iter()
                .filter(|(r, _)| *r == "user")
                .count();
            conn.update(
                &session,
                json!({ "sessionUpdate": "cursor_update", "cursorId": format!("after:{}", turn_id(turns)), "capabilities": { "fork": {} } }),
            );
        }
        conn.active.lock().unwrap().remove(&session);
        conn.result(&id, json!({ "stopReason": stop }));
    };
    let call_id = {
        let mut w = conn.world.lock().unwrap();
        w.next += 1;
        format!("call_{}", w.next)
    };
    // "上限", "混雑": codex-acp 2.18.0's answers at a usage limit of Codex's, and to any other failure.
    let failed = [("上限", -32003), ("混雑", -32603)];
    if let Some((why, code)) = failed.iter().find(|(why, _)| text.contains(why)) {
        conn.active.lock().unwrap().remove(&session);
        return conn.error(&id, *code, why);
    }
    let reply = if text.contains("サブエージェント") && text.contains("MCP") {
        let child = format!("{session}-child");
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "capabilities": {}, "title": "explorer" }),
        );
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": { "state": "running" } }),
        );
        conn.update(&child, mcp_call(&call_id, "files", "delete_file"));
        let answer = conn
            .ask(
                "session/request_permission",
                json!({ "sessionId": child, "toolCall": mcp_asked(&call_id), "options": mcp_options() }),
            )
            .await;
        let picked = str_of(&answer, &["outcome", "optionId"]).unwrap_or("").to_string();
        conn.update(
            &child,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": "completed" }),
        );
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": { "state": "idle", "stopReason": "end_turn" } }),
        );
        format!("答え：{picked}")
    } else if text.contains("権限") {
        let command = "/bin/bash -lc 'touch x.txt'";
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "kind": "execute", "title": "touch x.txt",
            "status": "in_progress", "rawInput": { "command": command, "cwd": "/w" } });
        // "先の呼び出しなし": asked about a call that was not told of. "終わった呼び出し": about one that has ended.
        // "始まる前": a command asked about before it starts.
        let untold = text.contains("先の呼び出しなし") || text.contains("始まる前");
        let mcp = text.contains("MCP") || text.contains("道具");
        let (server, tool) = if text.contains("道具") {
            let server = if text.contains("gasho") { "gasho" } else { "other" };
            (server, "orchestration_delegate")
        } else {
            ("files", "delete_file")
        };
        let call = if mcp {
            mcp_call(&call_id, server, tool)
        } else if text.contains("ファイル") {
            edit_call(&call_id)
        } else {
            call
        };
        if !untold {
            conn.update(&session, call);
        }
        if text.contains("終わった呼び出し") {
            conn.update(
                &session,
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": "completed" }),
            );
        }
        let decline =
            json!({ "optionId": "decline", "name": "No, continue without running it", "kind": "reject_once" });
        let cancel =
            json!({ "optionId": "cancel", "name": "No, and tell Codex what to do differently", "kind": "reject_once" });
        let once = json!({ "optionId": "allow_once", "name": "Yes, proceed", "kind": "allow_once" });
        let for_session = json!({ "optionId": "allow_for_session",
            "name": "Yes, and don't ask again for this command in this session", "kind": "allow_always" });
        let rule = json!({ "optionId": "accept_execpolicy_amendment",
            "name": "Yes, and don't ask again for commands that start with `touch x.txt`", "kind": "allow_always" });
        let mcp_session =
            json!({ "optionId": "allow_session", "name": "Allow for this session", "kind": "allow_always" });
        let mcp_always = json!({ "optionId": "allow_always", "name": "Always allow", "kind": "allow_always" });
        let host = json!({ "optionId": "apply_network_policy_amendment:0", "name": "Yes, and allow this host in the future",
            "kind": "allow_always" });
        // Codex's availableDecisions give the options and their order: "止めるが先" offers cancel before decline,
        // "ルール" a rule for such commands and no decline (as Codex asks about a command writing outside the
        // workspace), "ルールとセッション" both ways of allowing from now on. An MCP tool's ("MCP") offers allowing it
        // for the session and always (as codex-acp's buildMcpPermissionOptions): "MCP（ずっと）" only always. "ホスト"
        // offers only allowing a host from now on.
        let options = if text.contains("MCP（ずっと）") {
            vec![once, mcp_always, cancel]
        } else if text.contains("MCP") {
            vec![once, mcp_session, mcp_always, cancel]
        } else if text.contains("ホスト") {
            vec![once, host, decline, cancel]
        } else if text.contains("ルールとセッション") {
            vec![once, for_session, rule, decline, cancel]
        } else if text.contains("ルール") {
            vec![once, rule, cancel]
        } else if text.contains("止めるが先") {
            vec![once, for_session, cancel, decline]
        } else {
            vec![once, for_session, decline, cancel]
        };
        // As codex-acp 2.16.1 asks: an MCP tool's approval has only the call's id (what it is was told before), a file
        // change's has its paths, and a command's its command and folder.
        let command = if text.contains("長いコマンド") {
            format!("/bin/bash -lc 'echo {}'", "a".repeat(5000))
        } else {
            command.to_string()
        };
        let mut asked = json!({ "toolCallId": call_id, "kind": "execute", "status": "pending", "title": "touch x.txt",
            "rawInput": { "command": command, "cwd": "/w" } });
        let mut options = options;
        if mcp {
            asked = mcp_asked(&call_id);
            // The shape Gasho's tool is told apart by (gasho_tool_allowed); codex-acp 2.16.1 sends no rawInput.
            if text.contains("rawInput つき") {
                asked["rawInput"] = json!({ "server": server, "tool": tool, "arguments": {} });
            }
            if !text.contains("MCP（ずっと）") {
                options = mcp_options();
            }
        } else if text.contains("ファイル") {
            asked = json!({ "toolCallId": call_id, "kind": "edit", "status": "pending", "title": "Edit files" });
            if !untold {
                asked["locations"] = json!([{ "path": "/w/a.rs" }, { "path": "/w/b.rs" }]);
            }
            options = vec![
                json!({ "optionId": "allow_once", "name": "Yes, proceed", "kind": "allow_once" }),
                json!({ "optionId": "allow_for_session", "name": "Yes, and don't ask again for these files",
                    "kind": "allow_always" }),
                json!({ "optionId": "cancel", "name": "No, and tell Codex what to do differently", "kind": "reject_once" }),
            ];
        } else if text.contains("ネットワーク") {
            asked["title"] = json!("https network access to example.com");
            asked["rawInput"]["url"] = json!("https://example.com");
            asked["content"] = json!([{ "type": "content",
                "content": { "type": "text", "text": "https access to example.com" } }]);
            options = vec![
                json!({ "optionId": "allow_once", "name": "Yes, just this once", "kind": "allow_once" }),
                json!({ "optionId": "allow_for_session", "name": "Yes, and allow this host for this conversation",
                    "kind": "allow_always" }),
                json!({ "optionId": "decline", "name": "No, continue without running it", "kind": "reject_once" }),
            ];
        } else if text.contains("追加の") {
            let root = if text.contains("たくさん") {
                format!("/w/{}", "d".repeat(3000))
            } else {
                "/w/d".to_string()
            };
            asked = json!({ "toolCallId": call_id, "name": "request_permissions", "kind": "other", "status": "pending",
                "title": "Additional sandbox permissions",
                "rawInput": { "permissions": { "fileSystem": { "write": [root] } }, "cwd": "/w" } });
            options = vec![
                json!({ "optionId": "allow_permissions_turn", "name": "Yes, grant these permissions for this turn",
                    "kind": "allow_once" }),
                json!({ "optionId": "allow_permissions_session",
                    "name": "Yes, grant these permissions for this session", "kind": "allow_always" }),
                json!({ "optionId": "reject_permissions", "name": "No, continue without permissions",
                    "kind": "reject_once" }),
            ];
        }
        let answer = conn
            .ask(
                "session/request_permission",
                json!({ "sessionId": session, "toolCall": asked, "options": options }),
            )
            .await;
        let picked = str_of(&answer, &["outcome", "optionId"]).unwrap_or("").to_string();
        let ran = !matches!(picked.as_str(), "decline" | "cancel" | "");
        conn.update(
            &session,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "status": if ran { "completed" } else { "failed" },
                "rawOutput": { "formatted_output": if ran { "" } else { "declined" }, "exit_code": if ran { 0 } else { 1 } } }),
        );
        format!("答え：{picked}")
    } else if text.contains("質問") {
        if !*conn.forms.lock().unwrap() {
            return finish("質問：A と B のどちらで進めますか？".into(), "end_turn");
        }
        let answer = conn
            .ask(
                "elicitation/create",
                json!({ "sessionId": session, "mode": "form", "message": "A と B のどちらで進めますか？",
                    "requestedSchema": { "type": "object", "properties": {
                        "q0": { "type": "string", "title": "A と B のどちらで進めますか？", "oneOf": [{ "const": "A", "title": "A" }, { "const": "B", "title": "B" }] },
                        "q0_other": { "type": "string", "title": "Other", "description": "Optional free-form answer" },
                    } } }),
            )
            .await;
        format!("答え：{}", answer.get("content").cloned().unwrap_or(json!(null)))
    } else if text.contains("区切り") {
        // Writes, waits (gasho-daemon may go away meanwhile), and writes on: much of it when asked "たくさん".
        conn.chunk(&session, "agent_message_chunk", "書きはじめ。");
        let gate = conn.world.lock().unwrap().gate.clone();
        gate.notified().await;
        let mut said = String::from("書きはじめ。");
        if text.contains("たくさん") {
            for i in 0..50 {
                let line = format!("出力{i:02}。");
                conn.chunk(&session, "agent_message_chunk", &line);
                said.push_str(&line);
            }
        }
        conn.chunk(&session, "agent_message_chunk", "書きおわり。");
        said.push_str("書きおわり。");
        conn.world
            .lock()
            .unwrap()
            .threads
            .get_mut(&session)
            .unwrap()
            .said
            .push(("agent", said));
        return finish(String::new(), "end_turn");
    } else if text.contains("長く") {
        conn.chunk(&session, "agent_message_chunk", "書きはじめ。");
        cancel.notified().await;
        return finish(String::new(), "cancelled");
    } else if text.contains("サブエージェント") && *conn.subagents.lock().unwrap() {
        let child = format!("{session}-child");
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "capabilities": {}, "title": "explorer" }),
        );
        conn.update(
            &session,
            json!({ "sessionUpdate": "session_message", "messageId": "item_1:to:child", "senderSessionId": session,
                "recipientSessionId": child, "content": [{ "type": "text", "text": "README を読んで" }] }),
        );
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": { "state": "running" } }),
        );
        conn.update(
            &child,
            json!({ "sessionUpdate": "tool_call", "toolCallId": "child_call", "kind": "read", "title": "Read file 'README.md'",
                "status": "in_progress", "locations": [{ "path": "README.md" }] }),
        );
        conn.update(
            &child,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "child_call", "status": "completed" }),
        );
        conn.chunk(&child, "agent_message_chunk", "README は短い。");
        conn.update(
            &session,
            json!({ "sessionUpdate": "subagent_update", "sessionId": child, "state": { "state": "idle", "stopReason": "end_turn" } }),
        );
        "子の答えを受けました".to_string()
    } else if text.contains("検索") {
        conn.update(
            &session,
            json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "kind": "search", "title": "Web search",
                "status": "in_progress", "rawInput": { "type": "webSearch", "id": call_id, "query": "", "action": null } }),
        );
        conn.update(
            &session,
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": call_id, "title": "Web search: acp の仕様",
                "status": "completed", "rawInput": { "type": "webSearch", "id": call_id, "query": "acp の仕様",
                    "action": { "type": "search", "query": "acp の仕様", "queries": ["acp の仕様"] } } }),
        );
        "調べました".to_string()
    } else if text.trim() == "/compact" {
        if *conn.compaction.lock().unwrap() {
            conn.update(
                &session,
                json!({ "sessionUpdate": "compaction_update", "compactionId": "item_c", "status": "in_progress" }),
            );
            conn.update(
                &session,
                json!({ "sessionUpdate": "compaction_update", "compactionId": "item_c", "status": "completed" }),
            );
        }
        String::new()
    } else {
        let kinds: Vec<&str> = params
            .get("prompt")
            .and_then(Value::as_array)
            .map(|b| b.iter().filter_map(|b| str_of(b, &["type"])).collect())
            .unwrap_or_default();
        format!("応答：{text}（{}）", kinds.join(","))
    };
    finish(reply, "end_turn");
}
