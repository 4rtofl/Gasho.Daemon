// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mock of Antigravity's CLI (`gasho-daemon mock-agent agy …`, mock_agents.rs): `agy --version`, `agy models`, and
// `agy acp`, which speaks the Agent Client Protocol on its standard input and output as agy does (acp_rpc.rs,
// antigravity.rs). Its conversations are files of its own (scenario::Store) in agy/ of the mocks' folder, which
// session/load plays back, for every account; it reads nothing of a real agy. Also `agy login --no-browser`,
// `login --status` and `logout`, for the account of its HOME (login.rs). The same mock stands for Qwen Code
// (`gasho-daemon mock-agent qwen …`: `qwen --version` and `qwen --acp`), with Qwen Code's configOptions
// (reasoning_effort, with "none") and its conversations in qwen/.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

use super::limits;
use super::login::{self, Account, Cli};
use super::scenario::{self, Conversation, Event, Outcome, Step, Store, Switches, Turn};
use crate::managed::random_uuid;
use crate::reply_html::tools::HTML_SHOW;
use crate::util::{iso_time, now_ms};

pub const VERSION: &str = "1.5.26";
const MODEL: &str = "gemini-4-mock";
const LEVELS: [&str; 3] = ["low", "medium", "high"];
/// agy's modes (configOptions' "mode"), as agy 1.5.32 offers them.
const MODES: [(&str, &str); 4] = [
    ("default", "Default"),
    ("accept-edits", "Accept Edits"),
    ("auto", "Auto"),
    ("plan", "Plan"),
];
pub const QWEN_VERSION: &str = "0.30.0";
const QWEN_MODEL: &str = "qwen4-mock";
/// Qwen Code's reasoning_effort, as a model configured with these efforts offers them ("none" turns thinking off).
const QWEN_LEVELS: [&str; 4] = ["none", "low", "high", "xhigh"];
/// Qwen Code's modes, as 0.30.0 offers them.
const QWEN_MODES: [(&str, &str); 5] = [
    ("plan", "Plan"),
    ("default", "Default"),
    ("auto-edit", "Auto Edit"),
    ("auto", "Auto"),
    ("yolo", "YOLO"),
];

/// Where the mock keeps its conversations.
pub fn store() -> Option<Store> {
    super::mock_home().map(|h| store_in(h.join("agy")))
}

pub fn store_in(dir: PathBuf) -> Store {
    Store::new(dir.join("sessions"))
}

/// `gasho-daemon mock-agent qwen …`: the mock as Qwen Code.
pub fn qwen_main(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--version" | "-v") => {
            println!("{QWEN_VERSION}");
            0
        }
        Some("--acp") => {
            let Some(store) = super::mock_home().map(|h| store_in(h.join("qwen"))) else {
                eprintln!("the mock of qwen has no folder (GASHO_MOCK_HOME)");
                return 1;
            };
            run_stdio(store, true)
        }
        _ => {
            eprintln!("the mock of qwen does not know: {}", args.join(" "));
            2
        }
    }
}

/// Speaks ACP on the standard input and output until the input closes.
fn run_stdio(store: Store, qwen: bool) -> i32 {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let (input, output) = gasho_os::process::stdio();
    let (input, output) = (tokio::fs::File::from_std(input), tokio::fs::File::from_std(output));
    rt.block_on(serve(input, output, store, qwen));
    rt.shutdown_timeout(Duration::from_millis(100));
    0
}

pub fn main(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--version" | "-v") => {
            println!("agy {VERSION} (mock)");
            0
        }
        Some("models") => {
            println!("{MODEL}");
            0
        }
        Some("login") if args.get(1).map(String::as_str) == Some("--status") => match current() {
            Some(a) => {
                let (said, code) = login_status(&a);
                if code == 0 {
                    println!("{said}");
                } else {
                    eprintln!("{said}");
                }
                code
            }
            None => no_folder(),
        },
        Some("usage") if args.get(1).map(String::as_str) == Some("--json") => match current() {
            Some(a) => {
                let (said, code) = usage(&a, crate::util::now_ms());
                if code == 0 {
                    println!("{said}");
                } else {
                    eprintln!("{said}");
                }
                code
            }
            None => no_folder(),
        },
        Some("login") => match current() {
            Some(a) => login(&a, &mut std::io::stdin().lock(), &mut std::io::stdout()),
            None => no_folder(),
        },
        Some("logout") => match current().map(|a| a.log_out()) {
            Some(Ok(())) => {
                println!("Signed out.");
                0
            }
            Some(Err(e)) => {
                eprintln!("Error: failed to remove saved credentials: {e}");
                1
            }
            None => no_folder(),
        },
        Some("acp") => {
            let Some(store) = store() else {
                eprintln!("the mock of agy has no folder (GASHO_MOCK_HOME)");
                return 1;
            };
            run_stdio(store, false)
        }
        _ => {
            eprintln!("the mock of agy does not know: {}", args.join(" "));
            2
        }
    }
}

/// The account of the mock's HOME (login.rs): one of the mocks' accounts, else "home" (agy-home/ in the mocks'
/// folder). A real ~/.gemini is never read nor written.
fn current() -> Option<Account> {
    Account::current(Cli::Agy)
}

fn no_folder() -> i32 {
    eprintln!("the mock of agy has no folder (GASHO_MOCK_HOME)");
    1
}

/// What `agy login --status` says, with its exit code: 1 when not signed in.
fn login_status(account: &Account) -> (String, i32) {
    match account.identity() {
        Some(me) => (format!("Signed in as {} (Google OAuth).", me.email), 0),
        None => ("Error: not signed in; run 'agy login' to sign in".into(), 1),
    }
}

/// `agy usage --json`, as agy's: the 5 hours' and the week's limits of two groups of models, the shares remaining made
/// up from the account's number. The mock's model is in the first group; the second one's limits have no reset time,
/// as agy tells those nothing has been used of. Not logged in: an error, and 1.
fn usage(account: &Account, now: i64) -> (String, i32) {
    let Some(me) = account.identity() else {
        return (
            "Error: Please sign in to view account usage. Launch the CLI without arguments to sign in.".into(),
            1,
        );
    };
    let (five, week) = me.used();
    let marked = super::mock_home().and_then(|h| limits::used(&h, limits::AGY, now));
    let left = |used: u64| 1.0 - used as f64 / 100.0;
    let bucket = |window: &str, used: u64, resets: Option<i64>| {
        let mut b = json!({ "window": window, "remaining_fraction": left(used) });
        if let Some(ms) = resets {
            b["reset_time"] = json!(crate::util::iso_time(ms / 1000 * 1000).replace(".000Z", "Z"));
        }
        b
    };
    const HOUR: i64 = 3_600_000;
    let out = json!({
        "status": "SUCCESS",
        "command": { "name": "usage", "data": { "groups": [
            {
                "name": "Gemini Models",
                "description": "Models within this group: Gemini 4 (mock)",
                "buckets": [
                    bucket("weekly", week, Some(now + 43 * HOUR)),
                    match marked {
                        Some((percent, resets)) => bucket("5h", percent, Some(resets)),
                        None => bucket("5h", five, Some(now + 2 * HOUR)),
                    },
                ],
            },
            {
                "name": "Claude and GPT models",
                "description": "Models within this group: Claude (mock)",
                "buckets": [bucket("weekly", 0, None), bucket("5h", 0, None)],
            },
        ]}},
    });
    (out.to_string(), 0)
}

/// `agy login [--no-browser]` on its terminal, as agy's: the URL to open, then the code its page shows. A wrong one
/// (shorter than a page's) ends the login, as agy does not ask again.
fn login(account: &Account, input: &mut dyn std::io::BufRead, out: &mut dyn std::io::Write) -> i32 {
    let _ = write!(
        out,
        "Open this URL in a browser to sign in with Google:\n\n  {}\n\nPaste the authorization code (or full callback URL) and press Enter:\n",
        login::login_page(Cli::Agy)
    )
    .and_then(|()| out.flush());
    let mut code = String::new();
    if input.read_line(&mut code).unwrap_or(0) == 0 {
        let _ = writeln!(out, "Error: login cancelled: no authorization code was entered");
        return 1;
    }
    if !login::code_taken(&code) {
        let _ = writeln!(
            out,
            "Error: token exchange failed: oauth2: \"invalid_grant\" \"Bad Request\""
        );
        return 1;
    }
    match account.log_in() {
        Ok(me) => {
            let _ = writeln!(out, "Signed in as {} (Google OAuth).", me.email);
            0
        }
        Err(e) => {
            let _ = writeln!(out, "Error: {e}");
            1
        }
    }
}

/// What a prompt that runs is told: go on, stop (session/cancel), or stop because another prompt came.
const RUN: u8 = 0;
const CANCELLED: u8 = 1;
const OVERTAKEN: u8 = 2;

struct Session {
    model: String,
    level: String,
    /// Its mode: "default" each time the conversation opens, as agy's (not kept with it).
    mode: String,
    /// The goal /goal gave it last, while the agent runs.
    goal: Option<String>,
    running: Option<Arc<AtomicU8>>,
    /// What gasho-daemon gave it for the screen tools (mcpServers of session/new, load, resume), when it did.
    screen: Option<super::screen::ScreenEnv>,
}

struct Agent {
    out: mpsc::UnboundedSender<String>,
    waiting: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    next: AtomicU64,
    sessions: Mutex<HashMap<String, Session>>,
    store: Store,
    writing: Mutex<()>,
    /// It stands for Qwen Code.
    qwen: bool,
}

/// Speaks ACP on `read` and `write` until `read` ends.
pub async fn serve<R, W>(read: R, mut write: W, store: Store, qwen: bool)
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
                break;
            }
        }
    });
    let agent = Arc::new(Agent {
        out: tx,
        waiting: Mutex::new(HashMap::new()),
        next: AtomicU64::new(1),
        sessions: Mutex::new(HashMap::new()),
        store,
        writing: Mutex::new(()),
        qwen,
    });
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let method = v.get("method").and_then(Value::as_str).map(String::from);
        let params = v.get("params").cloned().unwrap_or(Value::Null);
        match (v.get("id").cloned(), method) {
            (Some(id), Some(method)) => {
                let agent = agent.clone();
                tokio::spawn(async move {
                    let answer = match agent.answer(&method, &params).await {
                        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                        Err((code, message)) => {
                            json!({ "jsonrpc": "2.0", "id": id, "error": agent.error(code, &message) })
                        }
                    };
                    agent.send(&answer);
                });
            }
            (None, Some(method)) if method == "session/cancel" => {
                if let Some(id) = params.get("sessionId").and_then(Value::as_str)
                    && let Some(run) = agent.sessions.lock().unwrap().get(id).and_then(|s| s.running.clone())
                {
                    run.store(CANCELLED, Ordering::SeqCst);
                }
            }
            (Some(id), None) => {
                let key = match &id {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if let Some(w) = agent.waiting.lock().unwrap().remove(&key) {
                    let _ = w.send(v.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            _ => {}
        }
    }
    // The input closed: agy ends then, also with a prompt still running.
    drop(agent);
    let _ = tokio::time::timeout(Duration::from_millis(500), writer).await;
}

type Answer = Result<Value, (i64, String)>;

impl Agent {
    fn send(&self, v: &Value) {
        let _ = self.out.send(format!("{v}\n"));
    }

    /// Qwen Code 0.30.0 says why a turn failed in `details` only, but for a quota used up.
    fn error(&self, code: i64, message: &str) -> Value {
        if !self.qwen || code != -32603 {
            return json!({ "code": code, "message": message });
        }
        let told = if message == limits::QWEN_TEXT {
            message
        } else {
            "Internal error"
        };
        json!({ "code": code, "message": told, "data": { "details": message } })
    }

    fn update(&self, session: &str, update: Value) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": update },
        }));
    }

    async fn ask(&self, method: &str, params: Value) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst).to_string();
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id.clone(), tx);
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        rx.await.ok()
    }

    fn config_options(&self, session: &str) -> Value {
        let (model, level, mode) = self
            .sessions
            .lock()
            .unwrap()
            .get(session)
            .map(|s| (s.model.clone(), s.level.clone(), s.mode.clone()))
            .unwrap_or_else(|| (self.model().into(), self.default_level().into(), "default".into()));
        let modes: Vec<Value> = self
            .modes()
            .iter()
            .map(|(v, n)| json!({ "value": v, "name": n }))
            .collect();
        if self.qwen {
            let levels: Vec<Value> = QWEN_LEVELS
                .iter()
                .map(|l| json!({ "value": l, "name": if *l == "none" { "Thinking off".to_string() } else { l.to_string() } }))
                .collect();
            return json!([
                { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": mode,
                  "options": modes },
                { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
                  "options": [{ "value": QWEN_MODEL, "name": "Qwen4 (mock)" }] },
                { "id": "reasoning_effort", "name": "Reasoning effort", "category": "thought_level", "type": "select",
                  "currentValue": level, "options": levels },
            ]);
        }
        let levels: Vec<Value> = LEVELS
            .iter()
            .map(|l| json!({ "value": l, "name": format!("{}{}", l[..1].to_uppercase(), &l[1..]) }))
            .collect();
        json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": model,
              "options": [{ "value": MODEL, "name": "Gemini 4 (mock)" }] },
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": mode,
              "options": modes },
            { "id": "thought_level", "name": "Thinking Level", "category": "thought_level", "type": "select",
              "currentValue": level, "options": levels },
        ])
    }

    fn model(&self) -> &'static str {
        if self.qwen { QWEN_MODEL } else { MODEL }
    }

    fn modes(&self) -> &'static [(&'static str, &'static str)] {
        if self.qwen { &QWEN_MODES } else { &MODES }
    }

    fn default_level(&self) -> &'static str {
        if self.qwen { "high" } else { "medium" }
    }

    /// Opens the conversation `c` with the params of session/new, load or resume (`p`).
    fn open(&self, c: &Conversation, p: &Value) {
        self.sessions.lock().unwrap().insert(
            c.id.clone(),
            Session {
                model: c.model.clone().unwrap_or_else(|| self.model().into()),
                level: c.effort.clone().unwrap_or_else(|| self.default_level().into()),
                mode: "default".into(),
                goal: None,
                running: None,
                screen: super::screen::of_acp(p),
            },
        );
    }

    /// What is switched on in the session.
    fn switches(&self, session: &str) -> Switches {
        let sessions = self.sessions.lock().unwrap();
        let Some(s) = sessions.get(session) else {
            return Switches::default();
        };
        Switches {
            plan: s.mode == "plan",
            fast: None,
            goal: s.goal.clone(),
            orchestration: s.screen.as_ref().is_some_and(|e| e.orchestration),
        }
    }

    fn commands(&self, session: &str) {
        self.update(session, commands_update(scenario::all()));
    }

    fn save_turn(&self, session: &str, turn: &Turn) {
        let _w = self.writing.lock().unwrap();
        let Some(mut c) = self.store.load(session) else { return };
        match c.turns.iter_mut().find(|t| t.id == turn.id) {
            Some(t) => *t = turn.clone(),
            None => c.turns.push(turn.clone()),
        }
        c.updated_ms = now_ms();
        if c.name.is_none() {
            c.name = Some(scenario::clip(&turn.prompt, 40));
        }
        let _ = self.store.save(&c);
    }

    async fn answer(self: &Arc<Self>, method: &str, p: &Value) -> Answer {
        let s = |k: &str| p.get(k).and_then(Value::as_str);
        let session = || {
            s("sessionId")
                .map(String::from)
                .ok_or((-32602, "no sessionId".to_string()))
        };
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "sessionCapabilities": { "resume": {}, "list": {} },
                    "promptCapabilities": { "image": true, "embeddedContext": false },
                },
                "authMethods": [],
                "agentInfo": if self.qwen {
                    json!({ "name": "qwen-code-mock", "title": "Qwen Code (mock)", "version": QWEN_VERSION })
                } else {
                    json!({ "name": "agy-mock", "title": "Antigravity (mock)", "version": VERSION })
                },
            })),
            "session/new" => {
                let cwd = s("cwd").unwrap_or("/");
                let c = Conversation::new(&random_uuid(), cwd, now_ms());
                self.store.save(&c).map_err(|e| (-32603, e))?;
                self.open(&c, p);
                let agent = self.clone();
                let id = c.id.clone();
                // After the answer, as agy says it.
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    agent.commands(&id);
                });
                Ok(json!({ "sessionId": c.id, "configOptions": self.config_options(&c.id) }))
            }
            "session/resume" => {
                let id = session()?;
                let c = match self.store.load(&id) {
                    Some(c) => c,
                    // gasho-daemon has the conversation, the mock lost it: it goes on with an empty one.
                    None => {
                        let c = Conversation::new(&id, s("cwd").unwrap_or("/"), now_ms());
                        self.store.save(&c).map_err(|e| (-32603, e))?;
                        c
                    }
                };
                self.open(&c, p);
                Ok(json!({ "configOptions": self.config_options(&id) }))
            }
            "session/load" => {
                let id = session()?;
                let c = self
                    .store
                    .load(&id)
                    .ok_or((-32002, format!("Session not found: {id}")))?;
                self.open(&c, p);
                self.replay(&c);
                Ok(json!({ "configOptions": self.config_options(&id) }))
            }
            "session/set_config_option" => {
                let id = session()?;
                let value = s("value").unwrap_or_default().to_string();
                {
                    let mut sessions = self.sessions.lock().unwrap();
                    let sess = sessions.get_mut(&id).ok_or((-32002, "no such session".to_string()))?;
                    match s("configId") {
                        Some("model") => sess.model = value.clone(),
                        Some("thought_level" | "reasoning_effort") => sess.level = value.clone(),
                        Some("mode") if self.modes().iter().any(|(m, _)| *m == value) => sess.mode = value.clone(),
                        _ => return Err((-32602, "no such option".into())),
                    }
                }
                let (model, level) = {
                    let sessions = self.sessions.lock().unwrap();
                    let sess = &sessions[&id];
                    (sess.model.clone(), sess.level.clone())
                };
                {
                    let _w = self.writing.lock().unwrap();
                    if let Some(mut c) = self.store.load(&id) {
                        c.model = Some(model);
                        c.effort = Some(level);
                        let _ = self.store.save(&c);
                    }
                }
                Ok(json!({ "configOptions": self.config_options(&id) }))
            }
            "session/list" => {
                let cwd = s("cwd");
                let sessions: Vec<Value> = self
                    .store
                    .all()
                    .into_iter()
                    .filter(|c| cwd.is_none_or(|w| c.cwd == w))
                    .map(|c| {
                        json!({
                            "sessionId": c.id, "cwd": c.cwd,
                            "title": c.name.clone().unwrap_or_else(|| c.preview()),
                            "updatedAt": iso_time(c.updated_ms),
                        })
                    })
                    .collect();
                Ok(json!({ "sessions": sessions }))
            }
            "session/close" => {
                if let Some(id) = s("sessionId") {
                    self.sessions.lock().unwrap().remove(id);
                }
                Ok(json!({}))
            }
            "session/prompt" => {
                let id = session()?;
                let blocks = p.get("prompt").and_then(Value::as_array);
                let texts: Vec<&str> = blocks
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect();
                let prompt = texts.join("\n");
                let run = Arc::new(AtomicU8::new(RUN));
                {
                    let mut sessions = self.sessions.lock().unwrap();
                    let sess = sessions.get_mut(&id).ok_or((-32002, "no such session".to_string()))?;
                    // The first block is what the person wrote: what gasho-daemon tells with it comes after.
                    if let Some(goal) = texts.first().and_then(|t| scenario::goal_of(t)) {
                        sess.goal = Some(goal);
                    }
                    if let Some(before) = sess.running.replace(run.clone()) {
                        before.store(OVERTAKEN, Ordering::SeqCst);
                    }
                }
                let r = self.run(&id, &prompt, &run).await;
                let mut sessions = self.sessions.lock().unwrap();
                if let Some(sess) = sessions.get_mut(&id)
                    && sess.running.as_ref().is_some_and(|r| Arc::ptr_eq(r, &run))
                {
                    sess.running = None;
                }
                r
            }
            _ => Err((-32601, "Method not found".into())),
        }
    }

    fn replay(&self, c: &Conversation) {
        for t in &c.turns {
            self.update(
                &c.id,
                json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": t.prompt } }),
            );
            for e in &t.events {
                match e {
                    Event::Text { text, .. } => self.update(
                        &c.id,
                        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
                    ),
                    Event::Command {
                        id,
                        command,
                        output,
                        status,
                    } => {
                        self.update(&c.id, tool_call(id, command, "pending"));
                        self.update(&c.id, tool_done(id, command, output, status == "completed"));
                    }
                    Event::Tool {
                        id,
                        name,
                        input,
                        output,
                        error,
                    } => {
                        self.update(&c.id, mcp_call(id, name, input, None));
                        let mut done = mcp_call(id, name, input, Some(output));
                        if *error {
                            done["status"] = json!("failed");
                        }
                        self.update(&c.id, done);
                    }
                    Event::Question { id, question, answer } => {
                        let call = question_call(id, question);
                        self.update(&c.id, call.clone());
                        let said = format!(
                            "「{}」→「{}」",
                            question.question,
                            answer.as_deref().unwrap_or("答えませんでした")
                        );
                        self.update(&c.id, question_done(call, Some(&said)));
                    }
                }
            }
            if let Some(e) = &t.error {
                self.update(
                    &c.id,
                    json!({ "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": format!("（エラーで止まりました：{e}）") } }),
                );
            }
        }
    }

    /// A prompt's turn; its answer is the prompt's result.
    async fn run(self: &Arc<Self>, session: &str, prompt: &str, run: &AtomicU8) -> Answer {
        let n = self.store.load(session).map_or(0, |c| c.turns.len());
        let (steps, usage) = scenario::reply_to(prompt, None, n, scenario::Agent::Antigravity);
        let mut turn = Turn {
            id: format!("turn-{}", &random_uuid()[..8]),
            prompt: prompt.into(),
            events: Vec::new(),
            outcome: Outcome::InProgress,
            error: None,
            usage,
            started_ms: now_ms(),
            completed_ms: None,
        };
        self.save_turn(session, &turn);
        if n == 0 {
            self.update(
                session,
                json!({ "sessionUpdate": "session_info_update", "title": scenario::clip(prompt, 40) }),
            );
        }
        let pace = scenario::pace();
        let stopped = || run.load(Ordering::SeqCst) != RUN;
        let mut failure = None;
        let mut answer: Option<String> = None;
        // The line of the HTML that was put out last.
        let mut html: Option<String> = None;
        let mut giving = super::orchestration::Giving::default();
        let declined = |turn: &mut Turn, text: &str| {
            let id = format!("{}-{}", turn.id, turn.events.len());
            self.update(
                session,
                json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }),
            );
            turn.events.push(Event::Text { id, text: text.into() });
        };
        for step in steps {
            tokio::time::sleep(pace).await;
            if stopped() {
                break;
            }
            let id = format!("{}-{}", turn.id, turn.events.len());
            match step {
                Step::Text(text) => {
                    let text = giving.told(&scenario::answered(&text, answer.as_deref(), html.as_deref()));
                    let text = self.switches(session).told(&text);
                    for piece in scenario::pieces(&text) {
                        self.update(
                            session,
                            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": piece } }),
                        );
                        tokio::time::sleep(pace / 3).await;
                    }
                    turn.events.push(Event::Text { id, text });
                }
                Step::Command { command, output, ask } => {
                    self.update(session, tool_call(&id, &command, "pending"));
                    let mut allowed = true;
                    if ask {
                        let call = tool_call(&id, &command, "pending");
                        let asked = json!({
                            "sessionId": session, "toolCall": call,
                            "options": [
                                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                                { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                            ],
                        });
                        let answer = self.ask("session/request_permission", asked).await;
                        allowed = answer
                            .as_ref()
                            .and_then(|a| a.pointer("/outcome/optionId"))
                            .and_then(Value::as_str)
                            == Some("allow");
                    }
                    let shown = if allowed { output } else { String::new() };
                    self.update(session, tool_done(&id, &command, &shown, allowed));
                    turn.events.push(Event::Command {
                        id,
                        command,
                        output: shown,
                        status: if allowed { "completed" } else { "failed" }.into(),
                    });
                    if !allowed {
                        declined(&mut turn, scenario::DECLINED_TEXT);
                        break;
                    }
                }
                Step::Wait { waits_for, then } => {
                    // Run as any command: gasho-daemon reads what the session waits for from the command itself
                    // (daemon/awaiting.rs), as agy gives its commands no id of the conversation.
                    let command = scenario::wait_command(&waits_for, &then);
                    let output = scenario::wait_output(session, &waits_for, &then);
                    self.update(session, tool_call(&id, &command, "pending"));
                    self.update(session, tool_done(&id, &command, &output, true));
                    turn.events.push(Event::Command {
                        id,
                        command,
                        output,
                        status: "completed".into(),
                    });
                }
                Step::Question(question) => {
                    let call = question_call(&id, &question);
                    self.update(session, call.clone());
                    let replied = self
                        .ask("elicitation/create", question_form(session, &id, &question))
                        .await;
                    // agy ends ask_question with nothing in its result (antigravity.rs records the answer in it).
                    self.update(session, question_done(call, None));
                    let given = replied.as_ref().and_then(|r| answer_of(r, &question));
                    turn.events.push(Event::Question {
                        id,
                        question,
                        answer: given.clone(),
                    });
                    let Some(given) = given else {
                        declined(&mut turn, scenario::UNANSWERED_TEXT);
                        break;
                    };
                    answer = Some(given);
                }
                // Only Claude Code's and Codex's scenarios (scenario.rs): Antigravity's agy shows none of these.
                Step::Plan(_)
                | Step::SendFile { .. }
                | Step::Background(_)
                | Step::Subagent(_)
                | Step::Automation(_)
                | Step::OlderPageError(_)
                | Step::AutoMode => {}
                Step::Image(rel) => {
                    let cwd = self.store.load(session).map(|c| c.cwd).unwrap_or_default();
                    let _ = scenario::write_image(&cwd, &rel);
                }
                Step::Tool { name, input, output } => {
                    self.update(session, mcp_call(&id, &name, &input, None));
                    self.update(session, mcp_call(&id, &name, &input, Some(&output)));
                    turn.events.push(Event::Tool {
                        id,
                        name,
                        input,
                        output,
                        error: false,
                    });
                }
                step @ (Step::Call { .. } | Step::Html(_)) => {
                    let (tool, input, may_refuse, pages) = match step {
                        Step::Call {
                            tool,
                            input,
                            may_refuse,
                        } => (tool, input, may_refuse, None),
                        Step::Html(p) => (HTML_SHOW.to_string(), p.input(), false, Some(p)),
                        _ => unreachable!("one of the two"),
                    };
                    let input = giving.input(&tool, input);
                    let refused = super::screen::refused_text(&tool);
                    let env = self
                        .sessions
                        .lock()
                        .unwrap()
                        .get(session)
                        .and_then(|s| s.screen.clone());
                    if !env.as_ref().is_some_and(|e| e.has(&tool)) {
                        // agy has no such tool: the session was not given it.
                        declined(
                            &mut turn,
                            &super::screen::no_tools_text(&tool, super::mock_home().as_deref()),
                        );
                        break;
                    }
                    let call = screen_call(&id, &tool, &input, None);
                    self.update(session, call.clone());
                    // agy asks for every call of a tool of an MCP server: gasho-daemon allows those of Gasho's
                    // (antigravity.rs, gasho_tool_allowed), and the person is asked by gasho-daemon's own question.
                    let asked = json!({
                        "sessionId": session, "toolCall": call,
                        "options": [
                            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                            { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                        ],
                    });
                    let allowed = self
                        .ask("session/request_permission", asked)
                        .await
                        .as_ref()
                        .and_then(|a| a.pointer("/outcome/optionId"))
                        .and_then(Value::as_str)
                        == Some("allow");
                    if !allowed {
                        let said = "The user denied this tool call.";
                        let mut done = screen_call(&id, &tool, &input, Some(said));
                        done["status"] = json!("failed");
                        self.update(session, done);
                        turn.events.push(Event::Tool {
                            id,
                            name: tool,
                            input,
                            output: said.into(),
                            error: true,
                        });
                        declined(&mut turn, refused);
                        break;
                    }
                    let (t, i) = (tool.clone(), input.clone());
                    let at = self.store.load(session).map(|c| c.cwd).unwrap_or_default();
                    let call = move || super::html::call(env.as_ref(), pages.as_ref(), &at, pace, &t, &i);
                    let called = tokio::task::spawn_blocking(call).await.ok().flatten();
                    let Some(called) = called else { break };
                    html = super::html::line_of(&called).or(html);
                    giving.heard(&tool, &called);
                    let mut done = screen_call(&id, &tool, &input, Some(&called.text()));
                    if called.error() {
                        done["status"] = json!("failed");
                    }
                    self.update(session, done);
                    turn.events.push(Event::Tool {
                        id,
                        name: tool,
                        input,
                        output: called.text(),
                        error: called.error(),
                    });
                    if called.error() && !may_refuse {
                        declined(&mut turn, refused);
                        break;
                    }
                }
                Step::PlanMode(on) => {
                    let mode = if on { "plan" } else { "default" };
                    if let Some(s) = self.sessions.lock().unwrap().get_mut(session) {
                        s.mode = mode.into();
                    }
                    self.update(
                        session,
                        json!({ "sessionUpdate": "current_mode_update", "currentModeId": mode }),
                    );
                }
                Step::Limit(l) => {
                    // The mocks' folder: the store is <home>/agy/sessions (store_in).
                    let home = self.store.dir.ancestors().nth(2);
                    let who = if self.qwen { limits::QWEN } else { limits::AGY };
                    if home.is_some_and(|h| limits::step(h, who, l, now_ms()).is_some()) {
                        if self.qwen {
                            failure = Some(limits::QWEN_TEXT.into());
                            break;
                        }
                        declined(&mut turn, &limits::agy_text(limits::RESETS_MS));
                        break;
                    }
                }
                Step::Fail(m) => {
                    failure = Some(m);
                    break;
                }
            }
            self.save_turn(session, &turn);
        }
        let total = self.store.load(session).map_or(0, |c| c.context()).max(usage.total());
        self.update(
            session,
            json!({ "sessionUpdate": "usage_update", "used": total, "size": scenario::CONTEXT_WINDOW }),
        );
        turn.completed_ms = Some(now_ms());
        let state = run.load(Ordering::SeqCst);
        turn.outcome = match (&failure, state) {
            (Some(_), _) => Outcome::Failed,
            (_, CANCELLED) => Outcome::Interrupted,
            _ => Outcome::Completed,
        };
        turn.error = failure.clone();
        self.save_turn(session, &turn);
        if let Some(m) = failure {
            return Err((-32603, m));
        }
        let reason = if state == CANCELLED { "cancelled" } else { "end_turn" };
        Ok(json!({
            "stopReason": reason,
            "usage": { "inputTokens": usage.input, "outputTokens": usage.output,
                       "cachedReadTokens": usage.cache_read, "totalTokens": usage.total() },
        }))
    }
}

/// A call of a screen tool, as mcp_call, with what agy puts in the rawInput of a call of an MCP server's tool (seen in
/// the spike of 4rtofl/Gasho.Epic#782): the server's name (ServerName), which gasho-daemon allows without asking, and
/// the tool's (ToolName).
fn screen_call(id: &str, tool: &str, input: &Value, output: Option<&str>) -> Value {
    let mut raw = input.as_object().cloned().unwrap_or_default();
    raw.insert("ServerName".into(), json!(crate::mcp::SERVER_NAME));
    raw.insert("ToolName".into(), json!(tool));
    let mut call = mcp_call(id, tool, input, output);
    call["rawInput"] = Value::Object(raw);
    call
}

/// A call of a tool of Gasho's MCP server, pending until it has `output`. It is named as agy's binary names MCP tools
/// (mcp_<server>_<tool>), with the tool's name as its title. agy 1.6.2 gives what a tool was given within what its own
/// tool for MCP was: only g2_check's is written so here, as gasho-daemon reads it (antigravity::checked_card).
fn mcp_call(id: &str, tool: &str, input: &Value, output: Option<&str>) -> Value {
    let raw = if tool == crate::g2::CHECK {
        json!({ "ServerName": crate::mcp::SERVER_NAME, "ToolName": tool, "Arguments": input })
    } else {
        input.clone()
    };
    let mut call = json!({
        "sessionUpdate": if output.is_some() { "tool_call_update" } else { "tool_call" }, "toolCallId": id,
        "name": format!("mcp_{}_{tool}", crate::mcp::SERVER_NAME), "title": tool, "kind": "other",
        "status": if output.is_some() { "completed" } else { "pending" }, "rawInput": raw,
    });
    if let Some(o) = output {
        call["content"] = json!([{ "type": "content", "content": { "type": "text", "text": o } }]);
    }
    call
}

/// agy's ask_question, as it calls it (one question, its options' labels), still running.
fn question_call(id: &str, q: &scenario::Question) -> Value {
    let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
    let asked = json!({ "questions": [{ "is_multi_select": false, "options": labels, "question": q.question }] });
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "name": "ask_question", "status": "in_progress",
        "kind": "other", "title": "Run ask_question", "rawInput": asked, "args": asked,
    })
}

/// ask_question ended; agy says nothing in its result, a conversation played back says the answer (`said`).
fn question_done(mut call: Value, said: Option<&str>) -> Value {
    call["sessionUpdate"] = json!("tool_call_update");
    call["status"] = json!("completed");
    if let Some(t) = said {
        call["content"] = json!([{ "type": "content", "content": { "type": "text", "text": t } }]);
    }
    call
}

/// The key of the question in agy's form, and of its free answer.
const QUESTION_KEY: &str = "q1";
const OTHER_KEY: &str = "q1_other";

/// What agy asks of the question of its call `call` (elicitation/create): a form, an option's value its number.
fn question_form(session: &str, call: &str, q: &scenario::Question) -> Value {
    let one_of: Vec<Value> = q
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| json!({ "const": (i + 1).to_string(), "title": o.label }))
        .collect();
    json!({
        "sessionId": session, "toolCallId": call, "mode": "form", "message": "The agent has a question.",
        "requestedSchema": { "type": "object", "properties": {
            QUESTION_KEY: { "type": "string", "title": q.question, "oneOf": one_of },
            OTHER_KEY: { "type": "string", "title": "Other",
                         "description": format!("Optional free-form answer to: {}", q.question) },
        } },
    })
}

/// What the reply to the form answers (antigravity.rs, reply_of): the option picked and what was written, joined;
/// None when it was declined or says nothing.
fn answer_of(reply: &Value, q: &scenario::Question) -> Option<String> {
    if reply.get("action").and_then(Value::as_str) != Some("accept") {
        return None;
    }
    let content = reply.get("content")?;
    let picked = content
        .get(QUESTION_KEY)
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<usize>().ok())
        .and_then(|n| q.options.get(n.checked_sub(1)?))
        .map(|o| o.label.clone());
    let written = content
        .get(OTHER_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(String::from);
    let said: Vec<String> = picked.into_iter().chain(written).collect();
    (!said.is_empty()).then(|| said.join("、"))
}

pub(crate) fn tool_call(id: &str, command: &str, status: &str) -> Value {
    json!({
        "sessionUpdate": "tool_call", "toolCallId": id, "name": "run_command", "title": command, "kind": "execute",
        "status": status, "rawInput": { "CommandLine": command },
    })
}

fn tool_done(id: &str, command: &str, output: &str, ok: bool) -> Value {
    let text = if ok {
        format!("Command exited with code 0.\n{output}")
    } else {
        "The user denied this command.".to_string()
    };
    json!({
        "sessionUpdate": "tool_call_update", "toolCallId": id, "name": "run_command", "title": command,
        "kind": "execute", "status": if ok { "completed" } else { "failed" },
        "rawInput": { "CommandLine": command },
        "content": [{ "type": "content", "content": { "type": "text", "text": text.trim_end() } }],
        "rawOutput": { "exit_code": if ok { 0 } else { 1 } },
    })
}

/// The commands "/" offers: agy's help, then the scenarios that Antigravity offers, named as "/" lists them.
fn commands_update(scenarios: &scenario::Scenarios) -> Value {
    let mut commands = vec![json!({ "name": "help", "description": "Show help (mock)" })];
    commands.extend(
        scenarios
            .offered(scenario::Agent::Antigravity)
            .map(|s| json!({ "name": s.command(), "description": s.listed() })),
    );
    json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_takes_a_code_of_the_page_once_and_ends_on_a_short_one_as_agy_does() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let dir = mocks.join("accounts/antigravity/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&dir).unwrap();
        let account = Account::of(Cli::Agy, &mocks, Some(&dir));
        let state = |a: &Account| {
            let (said, code) = login_status(a);
            crate::accounts::agy_state_of(&said, Some(code))
        };
        assert_eq!(state(&account).status, gasho_protocol::AgentStatus::LoginRequired);
        let mut out = Vec::new();
        assert_eq!(login(&account, &mut "abc\n".as_bytes(), &mut out), 1);
        let out = String::from_utf8(out).unwrap();
        assert_eq!(
            crate::accounts::url_in(&out).as_deref(),
            Some("https://example.com/gasho-mock-login?agent=agy")
        );
        assert_eq!(out.matches(crate::accounts::AGY_ASKS).count(), 1);
        assert_eq!(account.identity(), None);
        assert_eq!(login(&account, &mut "4/0AbCdEfGh\n".as_bytes(), &mut Vec::new()), 0);
        let st = state(&account);
        assert_eq!(st.status, gasho_protocol::AgentStatus::Available);
        assert_eq!((st.email.as_deref(), st.plan), (Some("agy-1@example.com"), None));
        // Where agy keeps its login under HOME, the only thing gasho-daemon keeps of what it wrote.
        assert!(dir.join(login::AGY_TOKEN).is_file());
        account.log_out().unwrap();
        assert_eq!(state(&account).status, gasho_protocol::AgentStatus::LoginRequired);
        // "home" is signed in as the mocks' own.
        assert_eq!(
            state(&Account::of(Cli::Agy, &mocks, None)).email.as_deref(),
            Some(login::HOME_EMAIL)
        );
    }

    #[test]
    fn usage_tells_each_account_s_limits_as_agy_does_and_nothing_without_a_login() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let dir = mocks.join("accounts/antigravity/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&dir).unwrap();
        let account = Account::of(Cli::Agy, &mocks, Some(&dir));
        let (said, code) = usage(&account, 0);
        assert_eq!(code, 1);
        assert!(crate::agy_usage::usage_of(&said, 0).groups.is_empty());
        assert_eq!(login(&account, &mut "4/0AbCdEfGh\n".as_bytes(), &mut Vec::new()), 0);
        let (said, code) = usage(&account, 0);
        assert_eq!(code, 0);
        let read = crate::agy_usage::usage_of(&said, 0);
        let (five, week) = account.identity().unwrap().used();
        let gemini = &read.groups[0];
        assert_eq!(gemini.models, ["Gemini 4 (mock)"]);
        assert!((gemini.five_hour.as_ref().unwrap().percent - five as f64).abs() < 1e-9);
        assert!((gemini.weekly.as_ref().unwrap().percent - week as f64).abs() < 1e-9);
        assert_eq!(
            gemini.five_hour.as_ref().unwrap().resets_at,
            Some(gasho_protocol::Int(2 * 3_600_000))
        );
        assert_eq!(read.groups[1].weekly.as_ref().unwrap().resets_at, None);
    }

    use crate::acp_rpc::{AcpRpc, Handler, Incoming};

    type Heard = Arc<Mutex<Vec<(String, Value)>>>;

    /// The mock on a pair of pipes, and gasho-daemon's connection to it, which allows every command (or none).
    fn connected(allow: bool) -> (tempfile::TempDir, Arc<AcpRpc>, Heard) {
        connected_with(move |_, _| {
            let option = if allow { "allow" } else { "deny" };
            json!({ "outcome": { "outcome": "selected", "optionId": option } })
        })
    }

    /// As connected, with `respond` answering each request (its method and params).
    fn connected_with(
        respond: impl Fn(&str, &serde_json::Map<String, Value>) -> Value + Send + Sync + 'static,
    ) -> (tempfile::TempDir, Arc<AcpRpc>, Heard) {
        connected_to(false, respond)
    }

    /// As connected_with; `qwen`: to the mock as Qwen Code.
    fn connected_to(
        qwen: bool,
        respond: impl Fn(&str, &serde_json::Map<String, Value>) -> Value + Send + Sync + 'static,
    ) -> (tempfile::TempDir, Arc<AcpRpc>, Heard) {
        let dir = tempfile::tempdir().unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (their_read, their_write) = tokio::io::split(theirs);
        tokio::spawn(serve(their_read, their_write, store_in(dir.path().join("agy")), qwen));
        let heard: Heard = Arc::default();
        let h = heard.clone();
        let handler: Handler = Arc::new(move |rpc, incoming| match incoming {
            Incoming::Notification { method, params } => h.lock().unwrap().push((method, Value::Object(params))),
            Incoming::Request { id, method, params } => {
                let answer = respond(&method, &params);
                h.lock().unwrap().push((method, Value::Object(params)));
                rpc.respond(&id, answer);
            }
            Incoming::Closed => {}
        });
        let (our_read, our_write) = tokio::io::split(ours);
        let rpc = AcpRpc::over(our_read, our_write, handler);
        (dir, rpc, heard)
    }

    fn kinds(heard: &Heard) -> Vec<String> {
        heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "session/update")
            .map(|(_, p)| p["update"]["sessionUpdate"].as_str().unwrap_or("").to_string())
            .collect()
    }

    const T: Option<Duration> = Some(Duration::from_secs(5));

    #[tokio::test]
    async fn a_prompt_streams_its_answer_runs_a_command_reports_the_context_and_ends_its_turn() {
        let (_dir, rpc, heard) = connected(true);
        let init = rpc
            .request("initialize", json!({ "protocolVersion": 1 }), T)
            .await
            .unwrap();
        assert_eq!(init["agentCapabilities"]["loadSession"], true);
        let s = rpc
            .request("session/new", json!({ "cwd": "/w", "mcpServers": [] }), T)
            .await
            .unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        assert!(
            s["configOptions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["category"] == "thought_level")
        );
        let r = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "こんにちは" }] }),
                T,
            )
            .await
            .unwrap();
        assert_eq!(r["stopReason"], "end_turn");
        let k = kinds(&heard);
        for want in [
            "session_info_update",
            "agent_message_chunk",
            "tool_call",
            "tool_call_update",
            "usage_update",
        ] {
            assert!(k.contains(&want.to_string()), "{want} in {k:?}");
        }
    }

    #[tokio::test]
    async fn a_refused_command_is_not_run_and_an_error_fails_the_prompt() {
        let (_dir, rpc, heard) = connected(false);
        let s = rpc.request("session/new", json!({ "cwd": "/w" }), T).await.unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        let r = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "許可して" }] }),
                T,
            )
            .await
            .unwrap();
        assert_eq!(r["stopReason"], "end_turn");
        let h = heard.lock().unwrap().clone();
        let asked = h.iter().find(|(m, _)| m == "session/request_permission").unwrap();
        assert_eq!(
            asked.1["toolCall"]["rawInput"]["CommandLine"],
            scenario::testing::asked_command()
        );
        assert!(h.iter().any(|(_, p)| p["update"]["status"] == "failed"));
        let e = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "エラー" }] }),
                T,
            )
            .await
            .unwrap_err();
        assert!(e.to_string().contains(&scenario::testing::fail_message()), "{e}");
    }

    // 4rtofl/Gasho.Daemon#563: agy ends a turn at a limit without an error.
    #[tokio::test]
    async fn as_qwen_code_it_ends_a_turn_with_an_error_that_tells_a_usage_limit_from_another_failure() {
        let (_dir, rpc, heard) = connected_to(true, |_, _| Value::Null);
        let s = rpc.request("session/new", json!({ "cwd": "/w" }), T).await.unwrap();
        for (text, limit) in [("エラー", false), ("上限", true)] {
            let prompt = json!({ "sessionId": s["sessionId"], "prompt": [{ "type": "text", "text": text }] });
            let e = rpc.request("session/prompt", prompt, T).await.unwrap_err();
            let crate::acp_rpc::RpcError::Failed { message, code, data } = &e else {
                panic!("{e:?}");
            };
            assert_eq!(*code, Some(-32603), "{e:?}");
            // As the real one's are told.
            let hit = crate::orchestration::limits::qwen_hit(message, data.as_ref());
            assert_eq!(hit.is_some(), limit, "{e:?}");
            if !limit {
                assert_eq!(message, "Internal error");
                let details = data.as_ref().and_then(|d| d["details"].as_str());
                assert_eq!(details, Some(scenario::testing::fail_message().as_str()));
            }
        }
        // What it said until then stays.
        assert!(kinds(&heard).contains(&"agent_message_chunk".to_string()));
    }

    #[tokio::test]
    async fn it_ends_when_its_input_closes_also_while_it_waits_for_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (their_read, their_write) = tokio::io::split(theirs);
        let served = tokio::spawn(serve(their_read, their_write, store_in(dir.path().into()), false));
        let (our_read, mut our_write) = tokio::io::split(ours);
        let mut lines = BufReader::new(our_read).lines();
        our_write
            .write_all(b"{\"id\":1,\"method\":\"session/new\",\"params\":{\"cwd\":\"/w\"}}\n")
            .await
            .unwrap();
        let answer: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let id = answer["result"]["sessionId"].as_str().unwrap().to_string();
        let prompt = json!({ "id": 2, "method": "session/prompt",
                             "params": { "sessionId": id, "prompt": [{ "type": "text", "text": "許可" }] } });
        our_write.write_all(format!("{prompt}\n").as_bytes()).await.unwrap();
        // Until it asks; the question is never answered.
        while let Ok(Some(line)) = lines.next_line().await {
            if line.contains("session/request_permission") {
                break;
            }
        }
        drop(our_write);
        drop(lines);
        tokio::time::timeout(Duration::from_secs(3), served)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn the_sample_conversation_is_listed_and_played_back_by_session_load() {
        let (dir, rpc, heard) = connected(true);
        store_in(dir.path().join("agy"))
            .save(&scenario::sample_conversation(
                "sample-agy",
                "/w",
                now_ms(),
                scenario::Agent::Antigravity,
            ))
            .unwrap();
        let list = rpc.request("session/list", json!({}), T).await.unwrap();
        assert_eq!(list["sessions"][0]["sessionId"], "sample-agy");
        assert_eq!(list["sessions"][0]["title"], scenario::SAMPLE_TITLE);
        rpc.request(
            "session/load",
            json!({ "sessionId": "sample-agy", "cwd": "/w", "mcpServers": [] }),
            T,
        )
        .await
        .unwrap();
        let k = kinds(&heard);
        assert_eq!(k.iter().filter(|k| *k == "user_message_chunk").count(), 5);
        assert!(k.contains(&"tool_call_update".to_string()));
        let missing = rpc
            .request("session/load", json!({ "sessionId": "nope", "cwd": "/w" }), T)
            .await
            .unwrap_err();
        assert!(
            matches!(missing, crate::acp_rpc::RpcError::Failed { code: Some(-32002), .. }),
            "{missing:?}"
        );
    }

    // The script of the steps: set_steps as a tool call that gasho-daemon names mcp_gasho_set_steps, with the list as
    // its input.
    #[test]
    fn set_steps_is_a_tool_call_named_as_agy_names_the_tools_of_an_mcp_server() {
        let input = scenario::testing::set_steps_input(1);
        let Some(gasho_protocol::TranscriptBlock::ToolUse {
            name,
            input: shown,
            summary,
            ..
        }) = crate::antigravity::tool_use(&mcp_call("c1", "set_steps", &input, None))
        else {
            panic!("a tool use");
        };
        assert_eq!(name, "mcp_gasho_set_steps");
        assert_eq!(summary.as_deref(), Some("set_steps"));
        assert_eq!(serde_json::from_str::<Value>(&shown).unwrap(), input);
        let done = mcp_call("c1", "set_steps", &input, Some("工程を受けました"));
        assert_eq!(done["sessionUpdate"], "tool_call_update");
        assert_eq!(done["status"], "completed");
    }

    // "/" lists the scenarios that Antigravity offers after a session starts, as gasho-daemon reads them, and the one
    // chosen, sent as its text, runs. A file added to the scenarios is listed where it is offered only.
    #[tokio::test]
    async fn the_slash_lists_the_scenarios_of_antigravity_and_one_chosen_runs() {
        let (_dir, rpc, heard) = connected(true);
        let s = rpc.request("session/new", json!({ "cwd": "/w" }), T).await.unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        let mut update = None;
        for _ in 0..100 {
            update = heard
                .lock()
                .unwrap()
                .iter()
                .find(|(_, p)| p["update"]["sessionUpdate"] == "available_commands_update")
                .map(|(_, p)| p["update"].clone());
            if update.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let listed = crate::antigravity::commands_of(&update.expect("the commands"));
        let want: Vec<(String, Option<String>)> = scenario::all()
            .offered(scenario::Agent::Antigravity)
            .map(|s| (s.command(), Some(s.listed())))
            .collect();
        let got: Vec<(String, Option<String>)> = listed.into_iter().map(|s| (s.name, s.description)).collect();
        assert_eq!(got[0].0, "help");
        assert_eq!(got[1..], want[..]);
        assert!(
            got.iter()
                .any(|(n, d)| n == "mock:error" && d.as_deref() == Some("エラー：ターンをエラーで止める"))
        );
        // What the box has once one is chosen (Gasho.Web's prompt-input.tsx), sent as its text (antigravity.rs).
        let e = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "/mock:error " }] }),
                T,
            )
            .await
            .unwrap_err();
        assert!(e.to_string().contains(&scenario::testing::fail_message()), "{e}");
        let added = scenario::testing::with(&[scenario::testing::ADDED]);
        let names: Vec<String> = crate::antigravity::commands_of(&commands_update(&added))
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!names.contains(&"mock:hello".to_string()), "{names:?}");
        assert_eq!(names.len(), 1 + 38);
    }

    /// A session of the mock, and a prompt of `text` in it, to its end; the text it wrote.
    async fn prompted(rpc: &AcpRpc, heard: &Heard, text: &str) -> (String, String) {
        let s = rpc.request("session/new", json!({ "cwd": "/w" }), T).await.unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        let r = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": text }] }),
                T,
            )
            .await
            .unwrap();
        assert_eq!(r["stopReason"], "end_turn");
        let written: String = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p["update"]["sessionUpdate"] == "agent_message_chunk")
            .map(|(_, p)| p["update"]["content"]["text"].as_str().unwrap())
            .collect();
        (id, written)
    }

    // 4rtofl/Gasho.Daemon#585
    #[tokio::test]
    async fn plan_and_a_goal_are_switched_as_agys_and_qwen_codes_and_told_and_plan_is_left_by_itself() {
        for qwen in [false, true] {
            let (_dir, rpc, heard) = connected_to(qwen, |_, _| Value::Null);
            let (id, written) = prompted(&rpc, &heard, "/mock:switches").await;
            assert!(
                written.contains("- Plan：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"),
                "{written}"
            );
            let set = json!({ "sessionId": id, "configId": "mode", "value": "plan" });
            let r = rpc.request("session/set_config_option", set, T).await.unwrap();
            let options = r["configOptions"].as_array().unwrap();
            assert_eq!(
                options.iter().find(|o| o["id"] == "mode").unwrap()["currentValue"],
                "plan"
            );
            let next = async |text: &str| {
                heard.lock().unwrap().clear();
                let prompt = json!([{ "type": "text", "text": text }, { "type": "text", "text": "<規則>" }]);
                rpc.request("session/prompt", json!({ "sessionId": id, "prompt": prompt }), T)
                    .await
                    .unwrap();
                let h = heard.lock().unwrap().clone();
                let of = |kind: &str, at: &str| -> Vec<String> {
                    h.iter()
                        .filter(|(_, p)| p["update"]["sessionUpdate"] == kind)
                        .map(|(_, p)| p["update"].pointer(at).unwrap().as_str().unwrap().to_string())
                        .collect()
                };
                (
                    of("agent_message_chunk", "/content/text").concat(),
                    of("current_mode_update", "/currentModeId"),
                )
            };
            next("/goal 試験をすべて通す").await;
            let (written, left) = next("/mock:switches").await;
            assert!(
                written.contains("- Plan：オン\n- ゴール：試験をすべて通す\n"),
                "{written}"
            );
            assert!(left.is_empty());
            let (written, left) = next("/mock:leave-plan").await;
            assert!(written.contains("- Plan：オフ"), "{written}");
            assert_eq!(left, ["default"]);
        }
    }

    // The question is ask_question and its form (elicitation/create): gasho-daemon shows it as Gasho's card of a
    // question, and its answer (as gasho-daemon gives it) is what the prompt goes on with; declined, it ends there.
    #[tokio::test]
    async fn the_question_is_asked_as_a_form_shown_as_gashos_card_and_its_answer_is_quoted_after_it() {
        use gasho_protocol::PermissionDecision::{Allow, Deny};
        for decision in [Allow, Deny] {
            let cards: Arc<Mutex<Vec<gasho_protocol::PermissionRequestInfo>>> = Arc::default();
            let c = cards.clone();
            let (_dir, rpc, heard) = connected_with(move |method, params| {
                assert_eq!(method, "elicitation/create");
                let (info, ask) = crate::antigravity::question_of(params).expect("a question Gasho shows");
                c.lock().unwrap().push(info);
                let answers = [gasho_protocol::QuestionAnswer {
                    picked: vec![gasho_protocol::Int(0)],
                    text: Some("急ぎで".into()),
                }];
                crate::antigravity::reply_of(&ask, decision, Some(&answers)).unwrap()
            });
            let (_, written) = prompted(&rpc, &heard, "/mock:question ").await;
            let card = cards.lock().unwrap()[0].clone();
            assert_eq!(card.tool_name, "AskUserQuestion");
            let q = &card.questions.unwrap()[0];
            assert_eq!(q.question, "調べたことを、どの形でまとめますか？");
            let labels: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
            assert_eq!(labels, ["表", "箇条書き", "文章"]);
            // The form is asked of the call of ask_question that gasho-daemon finds running.
            let h = heard.lock().unwrap().clone();
            let call = h.iter().find(|(_, p)| p["update"]["name"] == "ask_question").unwrap();
            let form = h.iter().find(|(m, _)| m == "elicitation/create").unwrap();
            assert_eq!(call.1["update"]["toolCallId"], form.1["toolCallId"]);
            assert!(
                h.iter()
                    .any(|(_, p)| p["update"]["name"] == "ask_question" && p["update"]["status"] == "completed")
            );
            if decision == Allow {
                assert!(written.contains("「表、急ぎで」でまとめます。"), "{written}");
            } else {
                assert!(written.ends_with(scenario::UNANSWERED_TEXT), "{written}");
                assert!(!written.contains("でまとめます"));
            }
        }
    }

    // The images: the PNG written in the session's folder before the text that shows it, and nothing shown of it.
    #[tokio::test]
    async fn the_images_write_the_png_in_the_folder_of_the_session_before_the_text() {
        let (dir, rpc, heard) = connected(true);
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let s = rpc.request("session/new", json!({ "cwd": work }), T).await.unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        let r = rpc
            .request(
                "session/prompt",
                json!({ "sessionId": id, "prompt": [{ "type": "text", "text": "画像を見せて" }] }),
                T,
            )
            .await
            .unwrap();
        assert_eq!(r["stopReason"], "end_turn");
        assert_eq!(
            std::fs::read(work.join("gasho-mock/mock-image.png")).unwrap(),
            scenario::IMAGE
        );
        let updates: Vec<Value> = heard
            .lock()
            .unwrap()
            .iter()
            .map(|(_, p)| p["update"]["sessionUpdate"].clone())
            .collect();
        assert!(!updates.iter().any(|u| u == "tool_call"), "{updates:?}");
        let written: String = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p["update"]["sessionUpdate"] == "agent_message_chunk")
            .map(|(_, p)| p["update"]["content"]["text"].as_str().unwrap())
            .collect();
        assert!(
            written.contains("![無い画像](gasho-mock/missing-image.png)"),
            "{written}"
        );
    }

    // The wait is run_command of `gasho-daemon session wait`, which gasho-daemon reads as the command's line
    // (antigravity.rs) and takes as what the session waits for (daemon/awaiting.rs); then the long text.
    #[tokio::test]
    async fn the_wait_is_a_command_that_gasho_daemon_reads_as_session_wait() {
        let (_dir, rpc, heard) = connected(true);
        let (_, written) = prompted(&rpc, &heard, "/mock:wait ").await;
        let waits: Vec<(String, String)> = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p["update"]["sessionUpdate"] == "tool_call")
            .filter_map(|(_, p)| crate::antigravity::command_line(&p["update"]))
            .filter_map(|c| crate::daemon::awaiting::wait_of_command(&c))
            .collect();
        assert_eq!(
            waits,
            [(
                "CI（ci.yml）の結果".to_string(),
                "落ちたら直して push し直す".to_string()
            )]
        );
        assert!(
            written.lines().filter(|l| l.starts_with("- ")).count() >= 3,
            "{written}"
        );
    }

    // A question answered is played back by session/load with its answer as the result of ask_question.
    #[test]
    fn a_question_played_back_says_its_answer() {
        let q = scenario::Question {
            header: "h".into(),
            question: "どれ？".into(),
            options: vec![],
        };
        let done = question_done(question_call("c1", &q), Some("「どれ？」→「A」"));
        assert_eq!(done["status"], "completed");
        assert_eq!(done["content"][0]["content"]["text"], "「どれ？」→「A」");
    }

    // The screens: a session given the screen tools in mcpServers (session/new) asks for each call as agy does for an
    // MCP server's tool, which gasho-daemon allows for Gasho's (antigravity.rs, gasho_tool_allowed), then calls it over
    // the control socket with its key. A refusal fails the call and ends the turn, except where the scenario goes on.
    #[tokio::test]
    async fn the_screen_tools_are_allowed_as_gashos_and_go_to_the_control_socket() {
        use super::super::screen::testing::{fake_daemon, refused_answer, shot_answer};
        let d = fake_daemon(vec![
            json!({ "content": [{ "type": "text", "text": "一覧" }], "isError": false }),
            shot_answer(),
            shot_answer(),
            refused_answer("止まっています。"),
            refused_answer("人の操作を待っています。"),
        ]);
        let mcp = crate::session_args::GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                screen: true,
                ..crate::mcp::Tools::ALL
            },
            screen: None,
        }
        .with_screen(d.env.key.clone(), d.env.socket.clone().into());
        let (_dir, rpc, heard) = connected_with(|method, params| match method {
            "session/request_permission" => match crate::antigravity::gasho_tool_allowed("ServerName", params) {
                Some(o) => json!({ "outcome": { "outcome": "selected", "optionId": o } }),
                None => json!({ "outcome": { "outcome": "selected", "optionId": "deny" } }),
            },
            _ => json!({}),
        });
        let s = rpc
            .request("session/new", json!({ "cwd": "/w", "mcpServers": [mcp.acp()] }), T)
            .await
            .unwrap();
        let id = s["sessionId"].as_str().unwrap().to_string();
        for scenario in ["/mock:screen", "/mock:screen-refused"] {
            let r = rpc
                .request(
                    "session/prompt",
                    json!({ "sessionId": id, "prompt": [{ "type": "text", "text": scenario }] }),
                    T,
                )
                .await
                .unwrap();
            assert_eq!(r["stopReason"], "end_turn");
        }
        let asked: Vec<String> = d
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|a| a["tool"].as_str().unwrap().into())
            .collect();
        assert_eq!(
            asked,
            [
                "screen_devices",
                "screen_screenshot",
                "screen_zoom",
                "screen_screenshot",
                "screen_screenshot"
            ]
        );
        let h = heard.lock().unwrap().clone();
        let permissions = h.iter().filter(|(m, _)| m == "session/request_permission").count();
        assert_eq!(permissions, 5);
        let failed: Vec<&Value> = h
            .iter()
            .filter(|(_, p)| p["update"]["sessionUpdate"] == "tool_call_update" && p["update"]["status"] == "failed")
            .map(|(_, p)| &p["update"])
            .collect();
        assert_eq!(failed.len(), 2);
        assert_eq!(failed[0]["name"], "mcp_gasho_screen_screenshot");
        let written: String = h
            .iter()
            .filter(|(_, p)| p["update"]["sessionUpdate"] == "agent_message_chunk")
            .map(|(_, p)| p["update"]["content"]["text"].as_str().unwrap())
            .collect();
        assert!(written.ends_with("利用者に伝えます（モック）。"), "{written}");

        // A session given none says so.
        let (_dir, rpc, heard) = connected(true);
        let (_, written) = prompted(&rpc, &heard, "/mock:screen").await;
        assert!(written.contains("Gasho の画面の道具がありません"), "{written}");
        assert_eq!(d.asked.lock().unwrap().len(), 5);
    }
}
