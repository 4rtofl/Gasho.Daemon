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

/// A conversation (a thread of Codex) the stand-in keeps.
#[derive(Clone, Debug, Default)]
pub(crate) struct FakeThread {
    pub cwd: String,
    /// What was said: (user or agent, text).
    pub said: Vec<(&'static str, String)>,
    pub model: String,
    pub effort: String,
    /// The text of session/new's (or session/load's) systemPrompt.
    pub system_prompt: Option<String>,
    /// session/new's (or session/load's) mcpServers.
    pub mcp_servers: Value,
}

#[derive(Default)]
pub(crate) struct World {
    pub logged_in: bool,
    /// initialize leaves sessionCapabilities.close out (the stand-in then refuses session/close).
    pub without_close: bool,
    /// initialize leaves sessionCapabilities.options out (as for JetBrains 2026.1).
    pub without_options: bool,
    /// The processes started, and those still running.
    pub started: usize,
    pub running: usize,
    /// Every message received, in the order received.
    pub received: Vec<Value>,
    pub threads: IndexMap<String, FakeThread>,
    /// The sessions closed with session/close.
    pub closed: Vec<String>,
    /// What the client answered to the stand-in's requests, in order.
    pub answers: Vec<Value>,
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
    subagents: Mutex<bool>,
    compaction: Mutex<bool>,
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
                ..World::default()
            })),
        }
    }

    /// Starts a process of the stand-in, and connects to it.
    pub fn connect(&self, handler: Handler) -> Arc<AcpRpc> {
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
        let conn = Arc::new(Conn {
            world: self.world.clone(),
            out: tx,
            asks: Mutex::default(),
            next_ask: AtomicU64::new(0),
            forms: Mutex::new(false),
            subagents: Mutex::new(false),
            compaction: Mutex::new(false),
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
                world.lock().unwrap().received.push(m.clone());
                on_message(&conn, m);
            }
            // Its input closed: codex-acp stops its app-server and ends.
            world.lock().unwrap().running -= 1;
            let _ = end_tx.send(());
            drop(conn);
        });
        AcpRpc::over(client_read, client_write, handler)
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

/// configOptions as codex-acp gives them for a thread on `model` at `effort`.
fn config_of(model: &str, effort: &str) -> Value {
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
    json!([
        { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": "agent",
          "options": [{ "value": "read-only", "name": "Read Only" }, { "value": "agent", "name": "Auto review" }, { "value": "agent-full-access", "name": "Full Access" }] },
        { "id": "model", "name": "Model", "description": "Model Codex uses for the session", "category": "model",
          "type": "select", "currentValue": model, "options": models },
        { "id": "reasoning_effort", "name": "Reasoning effort", "description": "How much reasoning effort the model should use",
          "category": "thought_level", "type": "select", "currentValue": effort, "options": efforts },
    ])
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

    fn config(&self, session: &str) -> Value {
        let w = self.world.lock().unwrap();
        let t = &w.threads[session];
        config_of(&t.model, &t.effort)
    }

    /// Applies initial configOptions in order; an unknown option or a stale value is skipped.
    fn apply(&self, session: &str, entries: Option<&Value>) {
        let mut w = self.world.lock().unwrap();
        let t = w.threads.get_mut(session).unwrap();
        for e in entries.and_then(Value::as_array).into_iter().flatten() {
            let (Some(config), Some(value)) = (str_of(e, &["configId"]), str_of(e, &["value"])) else {
                continue;
            };
            set_option(t, config, value);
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
fn set_option(t: &mut FakeThread, config: &str, value: &str) -> bool {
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
            *conn.subagents.lock().unwrap() = p.pointer("/clientCapabilities/subagents").is_some_and(Value::is_object);
            *conn.compaction.lock().unwrap() = p
                .pointer("/clientCapabilities/session/compaction")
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
                        "loadSession": true,
                        "promptCapabilities": { "embeddedContext": true, "image": true },
                        "sessionCapabilities": caps,
                        "mcpCapabilities": { "http": true, "sse": false },
                    },
                    "authMethods": [{ "id": "chat-gpt", "name": "Login with ChatGPT" }],
                }),
            );
        }
        "session/options" => {
            let (model, _, _, effort) = MODELS[0];
            conn.result(&id, json!({ "configOptions": config_of(model, effort) }));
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
                let Some(t) = w.threads.get_mut(&session) else {
                    drop(w);
                    return conn.error(&id, -32002, &format!("Session not found: {session}"));
                };
                if let Some(sp) = system_prompt_of(&p) {
                    t.system_prompt = Some(sp);
                }
                t.mcp_servers = p.get("mcpServers").cloned().unwrap_or(json!([]));
                t.said.clone()
            };
            // The conversation is replayed before the answer.
            for (role, text) in &said {
                let kind = if *role == "user" {
                    "user_message_chunk"
                } else {
                    "agent_message_chunk"
                };
                conn.chunk(&session, kind, text);
            }
            conn.open.lock().unwrap().insert(session.clone());
            conn.apply(&session, p.get("configOptions"));
            conn.result(&id, json!({ "configOptions": conn.config(&session) }));
            conn.after_setup(&session);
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
            let ok = {
                let mut w = conn.world.lock().unwrap();
                match w.threads.get_mut(&session) {
                    Some(t) => set_option(t, &config, &value),
                    None => false,
                }
            };
            if !ok {
                return conn.error(&id, -32602, "Invalid params");
            }
            conn.result(&id, json!({ "configOptions": conn.config(&session) }));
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
        conn.active.lock().unwrap().remove(&session);
        conn.result(&id, json!({ "stopReason": stop }));
    };
    let call_id = {
        let mut w = conn.world.lock().unwrap();
        w.next += 1;
        format!("call_{}", w.next)
    };
    let reply = if text.contains("権限") {
        let command = "/bin/bash -lc 'touch x.txt'";
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": call_id, "kind": "execute", "title": "touch x.txt",
            "status": "in_progress", "rawInput": { "command": command, "cwd": "/w" } });
        conn.update(&session, call);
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
        let answer = conn
            .ask(
                "session/request_permission",
                json!({ "sessionId": session, "toolCall": { "toolCallId": call_id, "title": "touch x.txt", "kind": "execute",
                    "rawInput": { "command": command, "cwd": "/w" } },
                    "options": options }),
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
