// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mock of Codex's CLI (`gasho-daemon mock-agent codex …`, mock_agents.rs): what gasho-daemon runs of `codex`, and
// the app-server that `codex app-server daemon start` leaves running, which speaks JSON-RPC over a WebSocket on a Unix
// socket as Codex's does (codex_rpc.rs, codex_sessions.rs). Its threads are files of its own (scenario::Store) in codex/
// of the mocks' folder; it reads and writes nothing of a real Codex.
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gasho_os::unix_socket::{UnixListener, UnixStream, listens};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use super::limits;
use super::login::{self, Account, Cli, Identity};
use super::scenario::{self, Agent, Conversation, Event, Outcome, Step, Store, Switches, Turn, Usage};
use crate::codex_map::FAST_TIER;
use crate::managed::random_uuid;
use crate::util::now_ms;

pub const VERSION: &str = "codex-cli 0.170.0";
const MODEL: &str = "gpt-5.5-codex-mock";
const SOCKET_DIR: &str = "app-server-control";
const SOCKET: &str = "app-server-control.sock";
const PID_FILE: &str = "mock-app-server.pid";
/// What a command run in the sandbox (command/exec) fails with on stderr, as where bubblewrap cannot start; without it,
/// the command ends well. Read from the app-server's own environment.
const BWRAP_ERROR_ENV: &str = "GASHO_MOCK_CODEX_BWRAP_ERROR";

/// The mock's CODEX_HOME: codex/ in the mocks' folder, where its threads are kept for every account, as the folder of
/// an account links to "home"'s threads. CODEX_HOME is followed only for an account's own (login.rs): its login and
/// the socket of its app-server; a real ~/.codex is never read nor written.
pub fn home() -> Option<PathBuf> {
    super::mock_home().map(|h| h.join("codex"))
}

/// The folder of the account the mock runs for: that of CODEX_HOME when it is one of the mocks' accounts, else home().
fn own_home() -> Option<PathBuf> {
    Account::current(Cli::Codex).map(|a| a.folder())
}

/// Who `account` is logged in as, if it is: "home" without the mocks' folder (in tests).
fn me_of(account: Option<&Account>) -> Option<Identity> {
    match account {
        Some(a) => a.identity(),
        None => Some(login::home_identity(Cli::Codex)),
    }
}

/// Who the account the mock runs for (CODEX_HOME) is logged in as.
fn me() -> Option<Identity> {
    me_of(Account::current(Cli::Codex).as_ref())
}

/// Where the threads of the mock under `home` are kept.
pub fn store_of(home: &Path) -> Store {
    Store::new(home.join("mock-threads"))
}

pub fn main(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--version"] | ["-V"] => {
            println!("{VERSION}");
            0
        }
        ["login", "status", ..] => match me() {
            Some(_) => {
                eprintln!("Logged in using ChatGPT (mock)");
                0
            }
            None => {
                eprintln!("Not logged in");
                1
            }
        },
        ["logout", ..] => match Account::current(Cli::Codex).map(|a| a.log_out()) {
            Some(Err(e)) => {
                eprintln!("{e}");
                1
            }
            _ => {
                eprintln!("Successfully logged out");
                0
            }
        },
        ["app-server"] => stdio_app_server(),
        ["app-server", "daemon", "start", ..] => daemon_start(),
        ["app-server", "daemon", "stop", ..] => daemon_stop(),
        ["app-server", "serve", home, socket] => serve(Path::new(home), Path::new(socket)),
        _ => {
            eprintln!("the mock of codex does not know: {}", words.join(" "));
            2
        }
    }
}

/// What command/exec answers, where the sandbox fails with `error` (BWRAP_ERROR_ENV).
fn ran_in_sandbox(error: Option<String>) -> Value {
    let error = error.filter(|e| !e.is_empty());
    json!({ "exitCode": i32::from(error.is_some()), "stdout": "", "stderr": error.unwrap_or_default() })
}

fn now_s() -> i64 {
    now_ms() / 1000
}

fn rate_limits() -> Value {
    rate_limits_of(me())
}

fn rate_limits_of(me: Option<Identity>) -> Value {
    let (five_hour, week) = me.as_ref().map_or((0, 0), Identity::used);
    let now = now_s();
    let marked = super::mock_home().and_then(|h| limits::used(&h, limits::CODEX, now_ms()));
    let (five_hour, resets) = marked.map_or((five_hour, now + 3 * 3600), |(percent, ms)| (percent, ms / 1000));
    json!({
        "limitId": "codex", "limitName": null,
        "primary": { "usedPercent": five_hour, "windowDurationMins": 300, "resetsAt": resets },
        "secondary": { "usedPercent": week, "windowDurationMins": 10080, "resetsAt": now + 3 * 86400 },
        "credits": null, "planType": me.and_then(|m| m.plan),
    })
}

fn rate_limits_read(me: Option<Identity>) -> Value {
    let snap = rate_limits_of(me);
    json!({ "rateLimits": snap, "rateLimitsByLimitId": { "codex": snap } })
}

fn account(me: Option<Identity>) -> Value {
    match me {
        Some(me) => json!({ "account": { "type": "chatgpt", "email": me.email, "planType": me.plan },
                            "requiresOpenaiAuth": false }),
        None => json!({ "account": null, "requiresOpenaiAuth": true }),
    }
}

/// How long a login with a device code waits before it ends by itself, as if the person had entered the code: 40
/// times pace(), 6 seconds with the default.
fn login_wait() -> Duration {
    if cfg!(test) {
        return Duration::from_millis(100);
    }
    scenario::pace() * 40
}

/// The device code a login shows, from its id.
fn user_code(login: &str) -> String {
    let hex: String = login.chars().filter(char::is_ascii_hexdigit).take(4).collect();
    format!("MOCK-{}", hex.to_uppercase())
}

/// `codex app-server` on stdio: what gasho-daemon reads of an account and its login with a device code
/// (accounts/stdio_rpc.rs), for the account of CODEX_HOME.
fn stdio_app_server() -> i32 {
    let who = Account::current(Cli::Codex);
    stdio_app_server_on(std::io::stdin().lock(), Arc::new(Mutex::new(std::io::stdout())), who);
    0
}

/// The app-server on stdio, reading `input` and writing `out`, for the account `who` ("home" without one).
fn stdio_app_server_on<W: Write + Send + 'static>(input: impl BufRead, out: Arc<Mutex<W>>, who: Option<Account>) {
    let write = |out: &Mutex<W>, v: &Value| {
        let mut o = out.lock().unwrap();
        writeln!(o, "{v}").and_then(|_| o.flush()).is_ok()
    };
    // The logins under way, by id, each with whether it was given up.
    let mut logins: HashMap<String, Arc<AtomicBool>> = HashMap::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (Some(id), Some(method)) = (v.get("id"), v.get("method").and_then(Value::as_str)) else {
            continue;
        };
        let me = || me_of(who.as_ref());
        let answer = match method {
            "initialize" => json!({ "id": id, "result": { "userAgent": "codex-mock" } }),
            "account/read" => json!({ "id": id, "result": account(me()) }),
            "account/rateLimits/read" => json!({ "id": id, "result": rate_limits_read(me()) }),
            "account/login/start" if v.pointer("/params/type").and_then(Value::as_str) == Some("chatgptDeviceCode") => {
                let login = random_uuid();
                let cancelled = Arc::new(AtomicBool::new(false));
                logins.insert(login.clone(), cancelled.clone());
                let answer = json!({ "id": id, "result": {
                    "type": "chatgptDeviceCode", "loginId": login,
                    "verificationUrl": login::login_page(Cli::Codex), "userCode": user_code(&login),
                }});
                if !write(&out, &answer) {
                    break;
                }
                let (out, who) = (out.clone(), who.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(login_wait());
                    if cancelled.load(Ordering::SeqCst) {
                        return;
                    }
                    let done = match who.map(|a| a.log_in()) {
                        Some(Ok(_)) => json!({ "loginId": login, "success": true, "error": null }),
                        Some(Err(e)) => json!({ "loginId": login, "success": false, "error": e }),
                        None => json!({ "loginId": login, "success": false, "error": "the mock has no folder" }),
                    };
                    write(&out, &json!({ "method": "account/login/completed", "params": done }));
                });
                continue;
            }
            "account/login/cancel" => {
                let login = v.pointer("/params/loginId").and_then(Value::as_str).unwrap_or("");
                match logins.remove(login) {
                    Some(cancelled) => {
                        cancelled.store(true, Ordering::SeqCst);
                        json!({ "id": id, "result": { "status": "canceled" } })
                    }
                    None => json!({ "id": id, "result": { "status": "notFound" } }),
                }
            }
            _ => json!({ "id": id, "error": { "code": -32601, "message": format!("the mock does not do {method}") } }),
        };
        if !write(&out, &answer) {
            break;
        }
    }
}

/// Where the app-server of `home` listens: in it as Codex's does, or, when that path is too long for a Unix socket
/// (108 bytes), in a folder of its own under XDG_RUNTIME_DIR (else /tmp) named after `home`.
fn socket_of(home: &Path) -> PathBuf {
    let socket = home.join(SOCKET_DIR).join(SOCKET);
    if socket.as_os_str().len() <= 100 {
        return socket;
    }
    // FNV-1a of the folder, for a short name that stays the same.
    let hash = home
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(gasho_os::fs::short_temp, PathBuf::from);
    base.join(format!("gasho-mock-codex-{hash:016x}")).join(SOCKET)
}

/// `codex app-server daemon start`: starts the app-server apart from this process unless it runs, and says where its
/// socket is, as a line of JSON.
fn daemon_start() -> i32 {
    let Some(home) = own_home() else {
        eprintln!("the mock of codex has no CODEX_HOME");
        return 1;
    };
    let socket = socket_of(&home);
    if listens(&socket) {
        println!("{}", json!({ "status": "alreadyRunning", "socketPath": socket }));
        return 0;
    }
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut server = std::process::Command::new(exe);
    server
        .args(["mock-agent", "codex", "app-server", "serve"])
        .arg(&home)
        .arg(&socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let started = gasho_os::process::spawn_group(&mut server);
    if let Err(e) = started {
        eprintln!("could not start the mock app-server: {e}");
        return 1;
    }
    for _ in 0..100 {
        if listens(&socket) {
            println!("{}", json!({ "status": "started", "socketPath": socket }));
            return 0;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("the mock app-server did not open {}", socket.display());
    1
}

/// `codex app-server daemon stop`.
fn daemon_stop() -> i32 {
    let Some(home) = own_home() else { return 0 };
    let dir = home.join(SOCKET_DIR);
    let socket = socket_of(&home);
    if let Some(pid) = std::fs::read_to_string(dir.join(PID_FILE))
        .ok()
        .and_then(|p| p.trim().parse::<i32>().ok())
    {
        gasho_os::process::signal(pid, gasho_os::process::SIGTERM);
    }
    let _ = std::fs::remove_file(dir.join(PID_FILE));
    let _ = std::fs::remove_file(&socket);
    // The folder of its own a socket of a long path got (socket_of).
    if let Some(own) = socket.parent().filter(|d| !d.starts_with(&home)) {
        let _ = std::fs::remove_dir(own);
    }
    println!("{}", json!({ "status": "stopped" }));
    0
}

fn serve(home: &Path, socket: &Path) -> i32 {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    match rt.block_on(listen(home, socket)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

async fn listen(home: &Path, socket: &Path) -> Result<(), String> {
    let dir = socket.parent().ok_or("no folder for the socket")?;
    for d in [dir, &home.join(SOCKET_DIR)] {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    let _ = std::fs::write(home.join(SOCKET_DIR).join(PID_FILE), std::process::id().to_string());
    // The threads are "home"'s for every account (home()).
    let server = Server::new(store_of(&self::home().unwrap_or_else(|| home.to_path_buf())));
    serve_on(listener, server).await;
    Ok(())
}

/// Answers every connection on `listener`.
pub async fn serve_on(listener: UnixListener, server: Arc<Server>) {
    while let Ok((stream, _)) = listener.accept().await {
        let server = server.clone();
        tokio::spawn(async move { server.connection(stream).await });
    }
}

pub struct Conn {
    tx: mpsc::UnboundedSender<String>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next: AtomicU64,
}

impl Conn {
    fn send(&self, v: &Value) {
        let _ = self.tx.send(v.to_string());
    }

    /// Asks the client, and gives its answer (its result, or its error as `{"error": …}`); None when the connection
    /// ended first.
    async fn ask(&self, method: &str, params: Value) -> Option<Value> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, tx);
        self.send(&json!({ "id": id, "method": method, "params": params }));
        rx.await.ok()
    }
}

struct Running {
    turn: String,
    cancel: Arc<AtomicBool>,
}

pub struct Server {
    store: Store,
    /// One writer at a time to the store.
    writing: Mutex<()>,
    conns: Mutex<HashMap<u64, Arc<Conn>>>,
    next_conn: AtomicU64,
    running: Mutex<HashMap<String, Running>>,
    /// What gasho-daemon gave each thread for the screen tools (mcp_servers.gasho of thread/start and
    /// thread/resume), while the app-server runs.
    screens: Mutex<HashMap<String, super::screen::ScreenEnv>>,
    /// What thread/settings/update and thread/goal/set switched each thread to, while the app-server runs.
    switched: Mutex<HashMap<String, Switches>>,
    /// The sandbox and approvals thread/settings/update gave each thread, likewise.
    permitted: Mutex<HashMap<String, Permitted>>,
}

type Answer = Result<Value, (i64, String)>;

fn failed(message: impl Into<String>) -> (i64, String) {
    (-32600, message.into())
}

/// What a thread does without asking, as Codex tells it: at first, Codex's own in a folder it trusts.
#[derive(Clone)]
struct Permitted {
    sandbox: Value,
    approval: Value,
    reviewer: Value,
}

impl Default for Permitted {
    fn default() -> Permitted {
        Permitted {
            sandbox: json!({ "type": "workspaceWrite" }),
            approval: json!("on-request"),
            reviewer: json!("user"),
        }
    }
}

impl Server {
    pub fn new(store: Store) -> Arc<Server> {
        Arc::new(Server {
            store,
            writing: Mutex::new(()),
            conns: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            running: Mutex::new(HashMap::new()),
            screens: Mutex::default(),
            switched: Mutex::default(),
            permitted: Mutex::default(),
        })
    }

    /// The thread `id` was given these for the screen tools (or none) when it was opened.
    fn screen_for(&self, id: &str, p: &Value) {
        let mut screens = self.screens.lock().unwrap();
        match super::screen::of_codex(p) {
            Some(env) => screens.insert(id.to_string(), env),
            None => screens.remove(id),
        };
    }

    /// What is switched on in the thread.
    fn switches(&self, id: &str) -> Switches {
        let orchestration = self.screens.lock().unwrap().get(id).is_some_and(|e| e.orchestration);
        let switched = self.switched.lock().unwrap().get(id).cloned().unwrap_or_default();
        Switches {
            fast: Some(switched.fast == Some(true)),
            orchestration,
            ..switched
        }
    }

    /// The thread's service tier and mode, as thread/start and the like and thread/settings/updated tell them.
    fn tier_and_mode(&self, id: &str) -> (Value, Value) {
        let s = self.switches(id);
        (
            json!(if s.fast == Some(true) { FAST_TIER } else { "default" }),
            json!({ "mode": if s.plan { "plan" } else { "default" } }),
        )
    }

    /// The thread's sandbox and approvals.
    fn permitted(&self, id: &str) -> Permitted {
        self.permitted.lock().unwrap().get(id).cloned().unwrap_or_default()
    }

    /// Switches the thread as `change` says, and tells of its settings.
    fn switch(&self, id: &str, change: impl FnOnce(&mut Switches)) {
        change(self.switched.lock().unwrap().entry(id.into()).or_default());
        let (tier, mode) = self.tier_and_mode(id);
        let permitted = self.permitted(id);
        let settings = json!({
            "serviceTier": tier, "collaborationMode": mode, "activePermissionProfile": null,
            "approvalPolicy": permitted.approval, "approvalsReviewer": permitted.reviewer,
            "sandboxPolicy": permitted.sandbox,
        });
        self.notify(
            "thread/settings/updated",
            json!({ "threadId": id, "threadSettings": settings }),
        );
    }

    async fn connection(self: Arc<Self>, stream: UnixStream) {
        let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (mut write, mut read) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let conn = Arc::new(Conn {
            tx,
            waiting: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        });
        let n = self.next_conn.fetch_add(1, Ordering::SeqCst);
        self.conns.lock().unwrap().insert(n, conn.clone());
        let writer = tokio::spawn(async move {
            while let Some(text) = rx.recv().await {
                if write.send(Message::text(text)).await.is_err() {
                    break;
                }
            }
        });
        while let Some(Ok(frame)) = read.next().await {
            let Message::Text(text) = frame else { continue };
            let Ok(v) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            let method = v.get("method").and_then(Value::as_str).map(String::from);
            match (v.get("id").cloned(), method) {
                (Some(id), Some(method)) => {
                    let params = v.get("params").cloned().unwrap_or(Value::Null);
                    let answer = match self.answer(&method, &params, &conn) {
                        Ok(result) => json!({ "id": id, "result": result }),
                        Err((code, message)) => json!({ "id": id, "error": { "code": code, "message": message } }),
                    };
                    conn.send(&answer);
                }
                (Some(id), None) => {
                    let Some(id) = id.as_u64() else { continue };
                    if let Some(w) = conn.waiting.lock().unwrap().remove(&id) {
                        let r = match v.get("error").filter(|e| !e.is_null()) {
                            Some(e) => json!({ "error": e }),
                            None => v.get("result").cloned().unwrap_or(Value::Null),
                        };
                        let _ = w.send(r);
                    }
                }
                _ => {}
            }
        }
        self.conns.lock().unwrap().remove(&n);
        conn.waiting.lock().unwrap().clear();
        writer.abort();
    }

    fn notify(&self, method: &str, params: Value) {
        let v = json!({ "method": method, "params": params });
        for c in self.conns.lock().unwrap().values() {
            c.send(&v);
        }
    }

    /// The conversation `id`. As Codex reads one, a turn that has no end and that no app-server works in was
    /// interrupted: its app-server ended before it did.
    fn load(&self, id: &str) -> Result<Conversation, (i64, String)> {
        // Held while the store is read: a turn is in it before it leaves `running`.
        let running = self.running.lock().unwrap();
        let mut c = self
            .store
            .load(id)
            .ok_or_else(|| failed(format!("no rollout found for thread id {id}")))?;
        let going_on = running.get(id).map(|r| r.turn.as_str());
        for t in &mut c.turns {
            if t.outcome == Outcome::InProgress && going_on != Some(t.id.as_str()) {
                t.outcome = Outcome::Interrupted;
            }
        }
        Ok(c)
    }

    fn update(&self, id: &str, f: impl FnOnce(&mut Conversation)) -> Option<Conversation> {
        let _w = self.writing.lock().unwrap();
        let mut c = self.store.load(id)?;
        f(&mut c);
        c.updated_ms = now_ms();
        let _ = self.store.save(&c);
        Some(c)
    }

    fn busy(&self, id: &str) -> bool {
        self.running.lock().unwrap().contains_key(id)
    }

    fn thread(&self, c: &Conversation) -> Value {
        let status = if self.busy(&c.id) {
            json!({ "type": "active", "activeFlags": [] })
        } else {
            json!({ "type": "idle" })
        };
        json!({
            "id": c.id, "cwd": c.cwd, "name": c.name, "preview": c.preview(),
            "createdAt": c.created_ms / 1000, "updatedAt": c.updated_ms / 1000,
            "status": status, "modelProvider": "openai", "source": "appServer", "ephemeral": false, "path": null,
            "turns": [],
        })
    }

    fn opened(&self, c: &Conversation) -> Value {
        let (tier, mode) = self.tier_and_mode(&c.id);
        let permitted = self.permitted(&c.id);
        json!({
            "thread": self.thread(c),
            "model": c.model.clone().unwrap_or_else(|| MODEL.into()),
            "reasoningEffort": c.effort.clone().unwrap_or_else(|| "medium".into()),
            // How far a session's subtasks may go (orchestration/access.rs), too.
            "approvalPolicy": permitted.approval,
            "approvalsReviewer": permitted.reviewer,
            "sandbox": permitted.sandbox,
            "activePermissionProfile": null,
            "serviceTier": tier,
            "collaborationMode": mode,
            "cwd": c.cwd,
        })
    }

    fn answer(self: &Arc<Self>, method: &str, p: &Value, conn: &Arc<Conn>) -> Answer {
        let s = |k: &str| p.get(k).and_then(Value::as_str);
        let thread_id = || s("threadId").ok_or_else(|| failed("no threadId"));
        match method {
            "initialize" => Ok(json!({ "userAgent": "codex-mock" })),
            "config/read" => Ok(json!({ "config": { "model": MODEL } })),
            "model/list" => Ok(json!({ "data": [{
                "id": MODEL, "model": MODEL, "displayName": "GPT-5.5 Codex (mock)", "description": "The mock's only model",
                "supportedReasoningEfforts": [
                    { "reasoningEffort": "low" }, { "reasoningEffort": "medium" }, { "reasoningEffort": "high" }],
                "defaultReasoningEffort": "medium", "isDefault": true, "hidden": false,
                "serviceTiers": [{ "id": FAST_TIER, "name": "Fast", "description": "The mock's: nothing is faster" }],
            }], "nextCursor": null })),
            "account/read" => Ok(account(me())),
            "account/rateLimits/read" => Ok(rate_limits_read(me())),
            "command/exec" => Ok(ran_in_sandbox(std::env::var(BWRAP_ERROR_ENV).ok())),
            "skills/list" => Ok(skills_list(scenario::all(), p)),
            "thread/start" => {
                let cwd = s("cwd").map(String::from).unwrap_or_else(|| "/".into());
                let mut c = Conversation::new(&random_uuid(), &cwd, now_ms());
                c.model = s("model").map(String::from);
                c.effort = p
                    .pointer("/config/model_reasoning_effort")
                    .and_then(Value::as_str)
                    .map(String::from);
                self.store.save(&c).map_err(failed)?;
                self.screen_for(&c.id, p);
                Ok(self.opened(&c))
            }
            "thread/resume" => {
                let c = self.load(thread_id()?)?;
                self.screen_for(&c.id, p);
                Ok(self.opened(&c))
            }
            "thread/read" => {
                let c = self.load(thread_id()?)?;
                Ok(self.opened(&c))
            }
            "thread/fork" => {
                let mut c = self.load(thread_id()?)?;
                c.id = random_uuid();
                c.name = None;
                c.created_ms = now_ms();
                c.updated_ms = c.created_ms;
                // The turns go with the fork, as Codex copies the rollout.
                self.store.save(&c).map_err(failed)?;
                self.screen_for(&c.id, p);
                Ok(self.opened(&c))
            }
            "thread/name/set" => {
                let id = thread_id()?;
                let name = s("name").map(String::from);
                self.update(id, |c| c.name = name.clone())
                    .ok_or_else(|| failed("no such thread"))?;
                self.notify("thread/name/updated", json!({ "threadId": id, "threadName": name }));
                Ok(json!({}))
            }
            "thread/settings/update" => {
                let id = thread_id()?;
                let given = |key: &str| p.get(key).filter(|v| !v.is_null()).cloned();
                if let Some(policy) = given("sandboxPolicy") {
                    self.permitted.lock().unwrap().entry(id.into()).or_default().sandbox = policy;
                }
                if let Some(approval) = given("approvalPolicy") {
                    self.permitted.lock().unwrap().entry(id.into()).or_default().approval = approval;
                }
                if let Some(reviewer) = given("approvalsReviewer") {
                    self.permitted.lock().unwrap().entry(id.into()).or_default().reviewer = reviewer;
                }
                self.switch(id, |switched| {
                    if let Some(tier) = p.get("serviceTier") {
                        switched.fast = Some(tier.as_str() == Some(FAST_TIER));
                    }
                    if let Some(mode) = p.pointer("/collaborationMode/mode") {
                        switched.plan = mode == "plan";
                    }
                });
                Ok(json!({}))
            }
            "thread/goal/set" => {
                let goal = s("objective").map(String::from);
                let mut switched = self.switched.lock().unwrap();
                switched.entry(thread_id()?.into()).or_default().goal = goal;
                Ok(json!({}))
            }
            "thread/unsubscribe" | "thread/inject_items" | "thread/shellCommand" | "thread/compact/start" => {
                Ok(json!({}))
            }
            "thread/list" => {
                let cwd = s("cwd");
                let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                let from = s("cursor").and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
                let all: Vec<Conversation> = self
                    .store
                    .all()
                    .into_iter()
                    .filter(|c| cwd.is_none_or(|w| c.cwd == w))
                    .collect();
                let page: Vec<Value> = all.iter().skip(from).take(limit).map(|c| self.thread(c)).collect();
                let next = (from + limit < all.len()).then(|| (from + limit).to_string());
                Ok(json!({ "data": page, "nextCursor": next }))
            }
            "thread/turns/list" => {
                let c = self.load(thread_id()?)?;
                let desc = s("sortDirection") == Some("desc");
                let with_items = matches!(s("itemsView"), Some("summary" | "full"));
                let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(100) as usize;
                let from = s("cursor").and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
                let mut turns: Vec<&Turn> = c.turns.iter().collect();
                if desc {
                    turns.reverse();
                }
                let page: Vec<Value> = turns
                    .iter()
                    .skip(from)
                    .take(limit)
                    .map(|t| turn_json(t, &c.cwd, with_items))
                    .collect();
                let next = (from + limit < turns.len()).then(|| (from + limit).to_string());
                Ok(json!({ "data": page, "nextCursor": next }))
            }
            "thread/items/list" => {
                let c = self.load(thread_id()?)?;
                let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
                let from = s("cursor").and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
                let all: Vec<Value> = c
                    .turns
                    .iter()
                    .flat_map(|t| {
                        items_of(t, &c.cwd)
                            .into_iter()
                            .map(|item| json!({ "turnId": t.id, "item": item }))
                    })
                    .collect();
                let page: Vec<Value> = all.iter().skip(from).take(limit).cloned().collect();
                let next = (from + limit < all.len()).then(|| (from + limit).to_string());
                Ok(json!({ "data": page, "nextCursor": next }))
            }
            "turn/start" => {
                let id = thread_id()?.to_string();
                let c = self.load(&id)?;
                if self.busy(&id) {
                    return Err(failed("a turn is running"));
                }
                let prompt: String = p
                    .get("input")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|i| i.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                // The skill "/" named, as gasho-daemon gives it with the text (codex_map.rs, skill_input).
                let skill = p
                    .get("input")
                    .and_then(Value::as_array)
                    .and_then(|a| {
                        a.iter()
                            .find(|i| i.get("type").and_then(Value::as_str) == Some("skill"))
                    })
                    .and_then(|i| i.get("name").and_then(Value::as_str))
                    .map(String::from);
                let turn = format!("turn-{}", &random_uuid()[..8]);
                let cancel = Arc::new(AtomicBool::new(false));
                self.running.lock().unwrap().insert(
                    id.clone(),
                    Running {
                        turn: turn.clone(),
                        cancel: cancel.clone(),
                    },
                );
                let (server, conn, t) = (self.clone(), conn.clone(), turn.clone());
                let n = c.turns.len();
                tokio::spawn(async move { server.run_turn(conn, id, t, (prompt, skill), n, cancel).await });
                Ok(json!({ "turn": { "id": turn, "status": "inProgress", "items": [], "error": null } }))
            }
            "turn/interrupt" => {
                let id = thread_id()?;
                if let Some(r) = self.running.lock().unwrap().get(id)
                    && s("turnId").is_none_or(|t| t == r.turn)
                {
                    r.cancel.store(true, Ordering::SeqCst);
                }
                Ok(json!({}))
            }
            _ => Err((-32601, format!("the mock does not do {method}"))),
        }
    }

    fn status(&self, thread: &str, status: Value) {
        self.notify("thread/status/changed", json!({ "threadId": thread, "status": status }));
    }

    fn save_turn(&self, thread: &str, turn: &Turn) {
        self.update(thread, |c| match c.turns.iter_mut().find(|t| t.id == turn.id) {
            Some(t) => *t = turn.clone(),
            None => c.turns.push(turn.clone()),
        });
    }

    async fn run_turn(
        self: Arc<Self>,
        conn: Arc<Conn>,
        thread: String,
        turn_id: String,
        // The message, and the skill "/" named with it.
        (prompt, skill): (String, Option<String>),
        n: usize,
        cancel: Arc<AtomicBool>,
    ) {
        let cwd = self.store.load(&thread).map(|c| c.cwd).unwrap_or_default();
        let (steps, usage) = scenario::reply_to(&prompt, skill.as_deref(), n, Agent::Codex);
        let mut turn = Turn {
            id: turn_id.clone(),
            prompt: prompt.clone(),
            events: Vec::new(),
            outcome: Outcome::InProgress,
            error: None,
            usage,
            started_ms: now_ms(),
            completed_ms: None,
        };
        self.save_turn(&thread, &turn);
        self.status(&thread, json!({ "type": "active", "activeFlags": [] }));
        self.notify(
            "turn/started",
            json!({ "threadId": thread, "turn": { "id": turn_id, "status": "inProgress", "items": [], "error": null } }),
        );
        let user = user_item(&turn);
        self.notify(
            "item/started",
            json!({ "threadId": thread, "turnId": turn_id, "item": user }),
        );
        self.notify(
            "item/completed",
            json!({ "threadId": thread, "turnId": turn_id, "item": user }),
        );
        let pace = scenario::pace();
        let item = |turn: &Turn| format!("{}-{}", turn.id, turn.events.len());
        let mut outcome = Outcome::Completed;
        let mut answer: Option<String> = None;
        let mut giving = super::orchestration::Giving::default();
        // The commands left running in the background, by their item's id.
        let mut left: Vec<(String, scenario::Background)> = Vec::new();
        for step in steps {
            tokio::time::sleep(pace).await;
            if cancel.load(Ordering::SeqCst) {
                outcome = Outcome::Interrupted;
                break;
            }
            match step {
                Step::Text(text) => {
                    let text = giving.told(&scenario::answered(&text, answer.as_deref()));
                    let text = self.switches(&thread).told(&text);
                    let id = item(&turn);
                    let started = json!({ "type": "agentMessage", "id": id, "text": "" });
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": started }),
                    );
                    for piece in scenario::pieces(&text) {
                        self.notify(
                            "item/agentMessage/delta",
                            json!({ "threadId": thread, "turnId": turn_id, "itemId": id, "delta": piece }),
                        );
                        tokio::time::sleep(pace / 3).await;
                    }
                    turn.events.push(Event::Text { id, text });
                    let done = items_of(&turn, &cwd).pop();
                    self.notify(
                        "item/completed",
                        json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                    );
                }
                Step::Command { command, output, ask } => {
                    let id = item(&turn);
                    let running = command_item(&id, &command, &cwd, "", "inProgress");
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": running }),
                    );
                    let mut status = "completed";
                    if ask {
                        self.status(
                            &thread,
                            json!({ "type": "active", "activeFlags": ["waitingOnApproval"] }),
                        );
                        let asked = json!({
                            "threadId": thread, "turnId": turn_id, "itemId": id, "command": command, "cwd": cwd,
                            "reason": "見本のファイルを作ります（モック）",
                            "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"],
                        });
                        let answer = tokio::select! {
                            a = conn.ask("item/commandExecution/requestApproval", asked) => a,
                            _ = until(&cancel) => None,
                        };
                        self.status(&thread, json!({ "type": "active", "activeFlags": [] }));
                        let allowed = answer.as_ref().and_then(|a| a.get("decision")).is_some_and(|d| {
                            d.as_str().is_some_and(|d| d == "accept" || d == "acceptForSession") || d.is_object()
                        });
                        if !allowed {
                            status = "declined";
                        }
                    }
                    let shown = if status == "completed" {
                        output.clone()
                    } else {
                        String::new()
                    };
                    turn.events.push(Event::Command {
                        id: id.clone(),
                        command,
                        output: shown,
                        status: status.into(),
                    });
                    let done = items_of(&turn, &cwd).pop();
                    self.notify(
                        "item/completed",
                        json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                    );
                    if cancel.load(Ordering::SeqCst) {
                        outcome = Outcome::Interrupted;
                        break;
                    }
                    if status == "declined" {
                        let id = item(&turn);
                        turn.events.push(Event::Text {
                            id,
                            text: scenario::DECLINED_TEXT.into(),
                        });
                        let done = items_of(&turn, &cwd).pop();
                        self.notify(
                            "item/completed",
                            json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                        );
                        break;
                    }
                }
                Step::Wait { waits_for, then } => {
                    // Run as any command: gasho-daemon reads what the session waits for from the command itself
                    // (daemon/awaiting.rs), as Codex's sandbox keeps the control socket from it.
                    let id = item(&turn);
                    let command = scenario::wait_command(&waits_for, &then);
                    let running = command_item(&id, &command, &cwd, "", "inProgress");
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": running }),
                    );
                    turn.events.push(Event::Command {
                        id,
                        command,
                        output: scenario::wait_output(&thread, &waits_for, &then),
                        status: "completed".into(),
                    });
                    let done = items_of(&turn, &cwd).pop();
                    self.notify(
                        "item/completed",
                        json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                    );
                }
                Step::Question(question) => {
                    let id = item(&turn);
                    self.status(
                        &thread,
                        json!({ "type": "active", "activeFlags": ["waitingOnUserInput"] }),
                    );
                    let asked = json!({ "threadId": thread, "turnId": turn_id, "itemId": id,
                                        "questions": [question_json(&question)] });
                    let replied = tokio::select! {
                        a = conn.ask("item/tool/requestUserInput", asked) => a,
                        _ = until(&cancel) => None,
                    };
                    self.status(&thread, json!({ "type": "active", "activeFlags": [] }));
                    let given = replied.as_ref().and_then(answer_of);
                    turn.events.push(Event::Question {
                        id,
                        question,
                        answer: given.clone(),
                    });
                    if cancel.load(Ordering::SeqCst) {
                        outcome = Outcome::Interrupted;
                        break;
                    }
                    let Some(given) = given else {
                        let id = item(&turn);
                        turn.events.push(Event::Text {
                            id,
                            text: scenario::UNANSWERED_TEXT.into(),
                        });
                        let done = items_of(&turn, &cwd).pop();
                        self.notify(
                            "item/completed",
                            json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                        );
                        break;
                    };
                    answer = Some(given);
                }
                Step::Background(b) => {
                    // A command the turn does not wait for: its item has no end in the turn, and gasho-daemon lists
                    // it in the background once the turn has ended (codex_sessions.rs, on_turn_end), until its end.
                    let id = item(&turn);
                    let running = command_item(&id, &b.command, &cwd, "", "inProgress");
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": running }),
                    );
                    turn.events.push(Event::Command {
                        id: id.clone(),
                        command: b.command.clone(),
                        output: String::new(),
                        status: "inProgress".into(),
                    });
                    left.push((id, b));
                }
                // Only Claude Code's scenarios (scenario.rs).
                Step::Plan(_)
                | Step::SendFile { .. }
                | Step::Subagent(_)
                | Step::Automation(_)
                | Step::OlderPageError(_)
                | Step::AutoMode => {}
                Step::Image(rel) => {
                    let _ = scenario::write_image(&cwd, &rel);
                }
                Step::Tool { name, input, output } => {
                    let id = item(&turn);
                    let running = mcp_item(&id, &name, &input, None);
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": running }),
                    );
                    turn.events.push(Event::Tool {
                        id,
                        name,
                        input,
                        output,
                        error: false,
                    });
                    let done = items_of(&turn, &cwd).pop();
                    self.notify(
                        "item/completed",
                        json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                    );
                }
                Step::Call {
                    tool,
                    input,
                    may_refuse,
                } => {
                    let input = giving.input(&tool, input);
                    let refused = super::screen::refused_text(&tool);
                    let env = self.screens.lock().unwrap().get(&thread).cloned();
                    let ended = |turn: &mut Turn, text: &str| {
                        let id = item(turn);
                        turn.events.push(Event::Text { id, text: text.into() });
                        let done = items_of(turn, &cwd).pop();
                        self.notify(
                            "item/completed",
                            json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                        );
                    };
                    if !env.as_ref().is_some_and(|e| e.has(&tool)) {
                        // Codex has no such tool: the thread was not given it.
                        ended(
                            &mut turn,
                            &super::screen::no_tools_text(&tool, super::mock_home().as_deref()),
                        );
                        break;
                    }
                    let id = item(&turn);
                    let running = mcp_item(&id, &tool, &input, None);
                    self.notify(
                        "item/started",
                        json!({ "threadId": thread, "turnId": turn_id, "item": running }),
                    );
                    // As Codex calls it: approved (default_tools_approval_mode), and waited for.
                    let (t, i) = (tool.clone(), input.clone());
                    let called = tokio::task::spawn_blocking(move || super::screen::call(env.as_ref(), &t, &i))
                        .await
                        .ok()
                        .flatten();
                    let Some(called) = called else { break };
                    giving.heard(&tool, &called);
                    let done = screen_item(&id, &tool, &input, &called);
                    turn.events.push(Event::Tool {
                        id,
                        name: tool,
                        input,
                        output: called.text(),
                        error: called.error(),
                    });
                    self.notify(
                        "item/completed",
                        json!({ "threadId": thread, "turnId": turn_id, "item": done }),
                    );
                    if called.error() && !may_refuse {
                        ended(&mut turn, refused);
                        break;
                    }
                }
                Step::PlanMode(on) => self.switch(&thread, |s| s.plan = on),
                Step::Limit(l) => {
                    let home = super::mock_home();
                    if home.is_some_and(|h| limits::step(&h, limits::CODEX, l, now_ms()).is_some()) {
                        turn.error = Some(limits::CODEX_TEXT.into());
                        outcome = Outcome::Failed;
                        break;
                    }
                }
                Step::Fail(message) => {
                    self.notify(
                        "error",
                        json!({ "threadId": thread, "turnId": turn_id, "willRetry": false, "error": { "message": message } }),
                    );
                    turn.error = Some(message);
                    outcome = Outcome::Failed;
                    break;
                }
            }
            self.save_turn(&thread, &turn);
        }
        turn.outcome = outcome;
        turn.completed_ms = Some(now_ms());
        self.save_turn(&thread, &turn);
        let total = self.store.load(&thread).map(|c| c.tokens()).unwrap_or(turn.usage);
        self.notify(
            "thread/tokenUsage/updated",
            json!({ "threadId": thread, "turnId": turn_id, "tokenUsage": {
                "total": token_json(&total), "last": token_json(&turn.usage),
                "modelContextWindow": scenario::CONTEXT_WINDOW,
            }}),
        );
        self.notify("account/rateLimits/updated", json!({ "rateLimits": rate_limits() }));
        self.running.lock().unwrap().remove(&thread);
        self.notify(
            "turn/completed",
            json!({ "threadId": thread, "turn": turn_json(&turn, &cwd, false) }),
        );
        self.status(&thread, json!({ "type": "idle" }));
        if !left.is_empty() {
            tokio::spawn(self.end_background(thread, turn_id, cwd, left));
        }
    }

    /// Ends the commands that a turn left running in the background, one after another, each after
    /// background_time(): their items end, as Codex ends them once their turn has ended.
    async fn end_background(
        self: Arc<Self>,
        thread: String,
        turn_id: String,
        cwd: String,
        left: Vec<(String, scenario::Background)>,
    ) {
        for (id, b) in left {
            tokio::time::sleep(scenario::background_time()).await;
            self.update(&thread, |c| {
                let events = c
                    .turns
                    .iter_mut()
                    .filter(|t| t.id == turn_id)
                    .flat_map(|t| t.events.iter_mut());
                for e in events {
                    if let Event::Command {
                        id: i, output, status, ..
                    } = e
                        && *i == id
                    {
                        *output = b.output.clone();
                        *status = "completed".into();
                    }
                }
            });
            let done = command_item(&id, &b.command, &cwd, &b.output, "completed");
            self.notify(
                "item/completed",
                json!({ "threadId": thread, "turnId": turn_id, "item": done }),
            );
        }
    }
}

/// Resolves once `flag` is set.
async fn until(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn token_json(u: &Usage) -> Value {
    json!({
        "totalTokens": u.total(), "inputTokens": u.input + u.cache_read, "cachedInputTokens": u.cache_read,
        "outputTokens": u.output, "reasoningOutputTokens": 0,
    })
}

fn outcome_word(o: &Outcome) -> &'static str {
    match o {
        Outcome::InProgress => "inProgress",
        Outcome::Completed => "completed",
        Outcome::Failed => "failed",
        Outcome::Interrupted => "interrupted",
    }
}

fn turn_json(t: &Turn, cwd: &str, with_items: bool) -> Value {
    json!({
        "id": t.id, "status": outcome_word(&t.outcome),
        "error": t.error.as_ref().map(|m| {
            let info = (m == limits::CODEX_TEXT).then_some("usageLimitExceeded");
            json!({ "message": m, "codexErrorInfo": info })
        }),
        "startedAt": t.started_ms / 1000, "completedAt": t.completed_ms.map(|m| m / 1000),
        "items": if with_items { items_of(t, cwd) } else { Vec::new() },
    })
}

fn user_item(t: &Turn) -> Value {
    json!({
        "type": "userMessage", "id": format!("{}-user", t.id), "startedAtMs": t.started_ms,
        "content": [{ "type": "text", "text": t.prompt, "text_elements": [] }],
    })
}

/// A command as Codex runs it, with a shell: in single quotes, or in double quotes when it has one
/// (codex_map.rs, unwrapped).
fn wrapped(command: &str) -> String {
    if !command.contains('\'') {
        return format!("/bin/bash -lc '{command}'");
    }
    let mut quoted = String::new();
    for c in command.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    format!("/bin/bash -lc \"{quoted}\"")
}

pub(crate) fn command_item(id: &str, command: &str, cwd: &str, output: &str, status: &str) -> Value {
    let done = status != "inProgress";
    json!({
        "type": "commandExecution", "id": id, "command": wrapped(command), "cwd": cwd,
        "processId": null, "source": "agent", "status": status,
        "commandActions": [{ "type": "unknown", "command": command }],
        "aggregatedOutput": if done { Value::String(output.into()) } else { Value::Null },
        "exitCode": if status == "completed" { json!(0) } else { Value::Null },
        "durationMs": if done { json!(40) } else { Value::Null },
    })
}

/// A call of a tool of Gasho's MCP server, as Codex gives it (mcpToolCall): in progress until it has `output`.
fn mcp_item(id: &str, tool: &str, input: &Value, output: Option<&str>) -> Value {
    json!({
        "type": "mcpToolCall", "id": id, "server": crate::mcp::SERVER_NAME, "tool": tool,
        "status": if output.is_some() { "completed" } else { "inProgress" },
        "arguments": input,
        "result": output.map(|o| json!({ "content": [{ "type": "text", "text": o }], "structuredContent": null })),
        "error": null,
        "durationMs": if output.is_some() { json!(5) } else { Value::Null },
    })
}

/// A call of a screen tool that ended, as Codex gives it: the content the server answered (its screenshot too), and
/// failed when it answered an error.
fn screen_item(id: &str, tool: &str, input: &Value, called: &super::screen::Called) -> Value {
    let mut item = mcp_item(id, tool, input, Some(""));
    item["result"] = json!({ "content": called.mcp_content(), "structuredContent": null });
    if called.error() {
        item["status"] = json!("failed");
    }
    item
}

/// A question of requestUserInput, as Codex asks it: one, with an answer of the person's own besides the options.
fn question_json(q: &scenario::Question) -> Value {
    let options: Vec<Value> = q
        .options
        .iter()
        .map(|o| json!({ "label": o.label, "description": o.description }))
        .collect();
    json!({ "id": QUESTION_ID, "header": q.header, "question": q.question, "isOther": true, "isSecret": false,
            "options": options })
}

const QUESTION_ID: &str = "q1";

/// What the reply to requestUserInput answers (codex_map.rs, reply_of): what was picked and written, joined; None
/// when nothing was (a refusal answers nothing).
fn answer_of(reply: &Value) -> Option<String> {
    let said: Vec<&str> = reply
        .pointer(&format!("/answers/{QUESTION_ID}/answers"))?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    (!said.is_empty()).then(|| said.join(", "))
}

/// A turn's items, as Codex lists them. A question is none: Codex keeps no item of it.
fn items_of(t: &Turn, cwd: &str) -> Vec<Value> {
    let mut items = vec![user_item(t)];
    for e in &t.events {
        items.push(match e {
            Event::Question { .. } => continue,
            Event::Text { id, text } => json!({ "type": "agentMessage", "id": id, "text": text }),
            Event::Command {
                id,
                command,
                output,
                status,
            } => command_item(id, command, cwd, output, status),
            Event::Tool {
                id,
                name,
                input,
                output,
                error,
            } => {
                let mut item = mcp_item(id, name, input, Some(output));
                if *error {
                    item["status"] = json!("failed");
                }
                item
            }
        });
    }
    items
}

/// What skills/list answers: the scenarios that Codex offers, as skills of the first folder asked for, named as "/"
/// lists them. Their files are not Codex's: nothing reads them.
fn skills_list(scenarios: &scenario::Scenarios, p: &Value) -> Value {
    let cwd = p.pointer("/cwds/0").and_then(Value::as_str).unwrap_or("/");
    let skills: Vec<Value> = scenarios
        .offered(Agent::Codex)
        .map(|s| {
            json!({ "name": s.command(), "description": s.listed(), "shortDescription": s.listed(),
                    "path": format!("mock-agents/scenarios/{}.json", s.id), "scope": "user", "enabled": true })
        })
        .collect();
    json!({ "data": [{ "cwd": cwd, "skills": skills, "errors": [] }] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex_rpc::{CodexRpc, Handler, Incoming};

    /// What the app-server on stdio answered to `lines`, after `wait`: a message a line.
    fn stdio(lines: &str, who: Option<Account>, wait: Duration) -> Vec<Value> {
        let out = Arc::new(Mutex::new(Vec::new()));
        stdio_app_server_on(lines.as_bytes(), out.clone(), who);
        std::thread::sleep(wait);
        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn a_login_with_a_device_code_ends_by_itself_and_logs_the_account_of_codex_home_in() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let dir = mocks.join("accounts/codex/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&dir).unwrap();
        let who = || Some(Account::of(Cli::Codex, &mocks, Some(&dir)));
        let read = r#"{"id":1,"method":"account/read","params":{}}"#;
        let before = stdio(read, who(), Duration::ZERO);
        assert_eq!(
            crate::accounts::codex_state_of(&before[0]["result"]).status,
            gasho_protocol::AgentStatus::LoginRequired
        );
        let start = r#"{"id":2,"method":"account/login/start","params":{"type":"chatgptDeviceCode"}}"#;
        let said = stdio(start, who(), login_wait() * 3);
        let login = &said[0]["result"];
        assert_eq!(
            login["verificationUrl"],
            "https://example.com/gasho-mock-login?agent=codex"
        );
        assert!(login["userCode"].as_str().unwrap().starts_with("MOCK-"));
        assert_eq!(said[1]["method"], "account/login/completed");
        assert_eq!(said[1]["params"]["loginId"], login["loginId"]);
        assert_eq!(said[1]["params"]["success"], true);
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, ["auth.json"]);
        let after = stdio(
            &format!(
                "{read}\n{}",
                r#"{"id":3,"method":"account/rateLimits/read","params":null}"#
            ),
            who(),
            Duration::ZERO,
        );
        let st = crate::accounts::codex_state_of(&after[0]["result"]);
        assert_eq!(st.status, gasho_protocol::AgentStatus::Available);
        assert_eq!(
            (st.email.as_deref(), st.plan.as_deref()),
            (Some("codex-1@example.com"), Some("pro"))
        );
        // Its usage is its own, not "home"'s.
        let home = rate_limits_of(Some(login::home_identity(Cli::Codex)));
        assert_ne!(after[1]["result"]["rateLimits"]["primary"], home["primary"]);
    }

    #[test]
    fn a_login_given_up_does_not_log_in() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let dir = mocks.join("accounts/codex/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&dir).unwrap();
        let account = Account::of(Cli::Codex, &mocks, Some(&dir));
        // The id of the login is made in it: the one given up is that of a pipe that answers first.
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let out = Arc::new(Mutex::new(Vec::new()));
        let reader = {
            let (out, account) = (out.clone(), account.clone());
            std::thread::spawn(move || {
                let input = std::io::BufReader::new(Lines(rx, Vec::new()));
                stdio_app_server_on(input, out, Some(account));
            })
        };
        tx.send(r#"{"id":1,"method":"account/login/start","params":{"type":"chatgptDeviceCode"}}"#.into())
            .unwrap();
        let login = loop {
            let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
            if let Some(l) = text.lines().next() {
                break serde_json::from_str::<Value>(l).unwrap()["result"]["loginId"].clone();
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        tx.send(json!({ "id": 2, "method": "account/login/cancel", "params": { "loginId": login } }).to_string())
            .unwrap();
        drop(tx);
        reader.join().unwrap();
        std::thread::sleep(login_wait() * 3);
        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        assert!(text.contains(r#""status":"canceled""#));
        assert!(!text.contains("account/login/completed"));
        assert_eq!(account.identity(), None);
    }

    /// Lines sent one by one, as a reader.
    struct Lines(std::sync::mpsc::Receiver<String>, Vec<u8>);

    impl std::io::Read for Lines {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(l) => self.1 = format!("{l}\n").into_bytes(),
                    Err(_) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    type Heard = Arc<Mutex<Vec<(String, Value)>>>;

    /// A server of the mock on a socket in a new folder, and a connection to it as gasho-daemon's, which allows
    /// every command (or none) and keeps what it heard.
    async fn connected(allow: bool) -> (tempfile::TempDir, Arc<CodexRpc>, Heard) {
        connected_with(move |_, _, _| json!({ "decision": if allow { "accept" } else { "decline" } })).await
    }

    /// As connected, with `respond` answering each request (its id, method and params).
    async fn connected_with(
        respond: impl Fn(&Value, &str, &serde_json::Map<String, Value>) -> Value + Send + Sync + 'static,
    ) -> (tempfile::TempDir, Arc<CodexRpc>, Heard) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        tokio::spawn(serve_on(listener, Server::new(store_of(dir.path()))));
        let heard: Heard = Arc::default();
        let h = heard.clone();
        let handler: Handler = Arc::new(move |rpc, incoming| match incoming {
            Incoming::Notification { method, params } => h.lock().unwrap().push((method, Value::Object(params))),
            Incoming::Request { id, method, params } => {
                let answer = respond(&id, &method, &params);
                h.lock().unwrap().push((method, Value::Object(params)));
                rpc.respond(&id, answer);
            }
            Incoming::Closed => {}
        });
        let rpc = CodexRpc::connect(socket.to_str().unwrap(), "1", handler).await.unwrap();
        (dir, rpc, heard)
    }

    async fn idle_after(heard: &Heard, n: usize) {
        for _ in 0..200 {
            let idles = heard
                .lock()
                .unwrap()
                .iter()
                .filter(|(m, p)| m == "thread/status/changed" && p["status"]["type"] == "idle")
                .count();
            if idles >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the turn did not end: {:?}", heard.lock().unwrap());
    }

    fn methods(heard: &Heard) -> Vec<String> {
        heard.lock().unwrap().iter().map(|(m, _)| m.clone()).collect()
    }

    #[tokio::test]
    async fn a_turn_streams_its_answer_runs_a_command_counts_its_tokens_and_ends_idle() {
        let (_dir, rpc, heard) = connected(true).await;
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        assert_eq!(t["thread"]["status"]["type"], "idle");
        let started = rpc
            .request(
                "turn/start",
                json!({ "threadId": id, "input": [{ "type": "text", "text": "こんにちは" }] }),
            )
            .await
            .unwrap();
        assert!(started["turn"]["id"].is_string());
        idle_after(&heard, 1).await;
        let m = methods(&heard);
        for want in [
            "turn/started",
            "item/agentMessage/delta",
            "item/completed",
            "thread/tokenUsage/updated",
            "turn/completed",
        ] {
            assert!(m.contains(&want.to_string()), "{want} in {m:?}");
        }
        let items = rpc
            .request("thread/items/list", json!({ "threadId": id }))
            .await
            .unwrap();
        let types: Vec<&str> = items["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["item"]["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            types,
            ["userMessage", "agentMessage", "commandExecution", "agentMessage"]
        );
        let turns = rpc
            .request("thread/turns/list", json!({ "threadId": id, "sortDirection": "asc" }))
            .await
            .unwrap();
        assert_eq!(turns["data"][0]["status"], "completed");
    }

    #[tokio::test]
    async fn a_command_that_asks_waits_for_the_answer_and_a_refusal_ends_the_turn_without_it() {
        let (_dir, rpc, heard) = connected(false).await;
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": id, "input": [{ "type": "text", "text": "許可を求めて" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 1).await;
        let h = heard.lock().unwrap().clone();
        let asked = h
            .iter()
            .find(|(m, _)| m == "item/commandExecution/requestApproval")
            .unwrap();
        assert_eq!(asked.1["command"], scenario::testing::asked_command());
        assert!(
            h.iter().any(
                |(m, p)| m == "thread/status/changed" && p["status"]["activeFlags"] == json!(["waitingOnApproval"])
            )
        );
        let declined = h
            .iter()
            .any(|(m, p)| m == "item/completed" && p["item"]["status"] == "declined");
        assert!(declined);
        let last_text = h
            .iter()
            .rev()
            .find(|(m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage")
            .unwrap();
        assert_eq!(last_text.1["item"]["text"], scenario::DECLINED_TEXT);
    }

    #[tokio::test]
    async fn an_error_fails_the_turn_with_its_message() {
        let (_dir, rpc, heard) = connected(true).await;
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": id, "input": [{ "type": "text", "text": "エラーを" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 1).await;
        let h = heard.lock().unwrap().clone();
        let done = h.iter().find(|(m, _)| m == "turn/completed").unwrap();
        assert_eq!(done.1["turn"]["status"], "failed");
        assert_eq!(done.1["turn"]["error"]["message"], scenario::testing::fail_message());
    }

    #[tokio::test]
    async fn the_sample_conversation_is_listed_for_its_folder_and_read_back_whole() {
        let (dir, rpc, _heard) = connected(true).await;
        store_of(dir.path())
            .save(&scenario::sample_conversation(
                "sample-codex",
                "/w",
                now_ms(),
                Agent::Codex,
            ))
            .unwrap();
        let list = rpc
            .request("thread/list", json!({ "cwd": "/w", "limit": 50 }))
            .await
            .unwrap();
        assert_eq!(list["data"][0]["id"], "sample-codex");
        assert_eq!(list["data"][0]["name"], scenario::SAMPLE_TITLE);
        let other = rpc
            .request("thread/list", json!({ "cwd": "/x", "limit": 50 }))
            .await
            .unwrap();
        assert_eq!(other["data"], json!([]));
        let resumed = rpc
            .request(
                "thread/resume",
                json!({ "threadId": "sample-codex", "excludeTurns": true }),
            )
            .await
            .unwrap();
        assert_eq!(resumed["thread"]["cwd"], "/w");
        let turns = rpc
            .request(
                "thread/turns/list",
                json!({ "threadId": "sample-codex", "sortDirection": "asc", "limit": 100 }),
            )
            .await
            .unwrap();
        let statuses: Vec<&str> = turns["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["status"].as_str().unwrap())
            .collect();
        assert_eq!(statuses, ["completed", "completed", "completed", "completed", "failed"]);
        let missing = rpc.request("thread/resume", json!({ "threadId": "nope" })).await;
        assert!(missing.unwrap_err().to_string().contains("no rollout found"));
    }

    // 4rtofl/Gasho.Daemon#537: a turn stopped with its app-server was read as one still going on, which no thread did.
    #[tokio::test]
    async fn a_turn_left_by_an_app_server_that_ended_is_read_as_interrupted_and_the_others_as_they_ended() {
        let (dir, rpc, _heard) = connected(true).await;
        let mut left = scenario::sample_conversation("left", "/w", now_ms(), Agent::Codex);
        let last = left.turns.last_mut().unwrap();
        (last.outcome, last.error, last.completed_ms) = (Outcome::InProgress, None, None);
        let turn = last.id.clone();
        store_of(dir.path()).save(&left).unwrap();
        let resumed = rpc
            .request("thread/resume", json!({ "threadId": "left", "excludeTurns": true }))
            .await
            .unwrap();
        assert_eq!(resumed["thread"]["status"]["type"], "idle");
        let turns = rpc
            .request(
                "thread/turns/list",
                json!({ "threadId": "left", "sortDirection": "asc" }),
            )
            .await
            .unwrap();
        let statuses: Vec<&str> = turns["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            ["completed", "completed", "completed", "completed", "interrupted"]
        );

        // The one an app-server works in goes on.
        let server = Server::new(store_of(dir.path()));
        let cancel = Arc::default();
        server
            .running
            .lock()
            .unwrap()
            .insert("left".into(), Running { turn, cancel });
        let read = server.load("left").unwrap();
        assert_eq!(read.turns.last().unwrap().outcome, Outcome::InProgress);
    }

    // The script of the steps: set_steps is an mcpToolCall of the server gasho, which gasho-daemon names
    // mcp__gasho__set_steps, with the list as its input.
    #[test]
    fn set_steps_is_a_call_of_gashos_mcp_server_that_gasho_daemon_names_as_claude_code_does() {
        let turn = scenario::sample_turn("工程に分けて", 0, "t1", 0, Agent::Codex);
        let calls: Vec<Value> = items_of(&turn, "/w")
            .into_iter()
            .filter(|i| i["type"] == "mcpToolCall")
            .collect();
        assert_eq!(calls.len(), 4);
        let call = crate::codex_map::tool_of(&calls[0]).unwrap();
        assert_eq!(call.name, "mcp__gasho__set_steps");
        assert_eq!(call.input, scenario::testing::set_steps_input(0));
        assert_eq!(calls[0]["status"], "completed");
        assert_eq!(
            calls[0]["result"]["content"][0]["text"],
            crate::steps::answer(&scenario::testing::set_steps_input(0)).0
        );
        assert_eq!(mcp_item("i", "set_steps", &json!({}), None)["status"], "inProgress");
    }

    // "/" lists the scenarios that Codex offers, as gasho-daemon reads skills/list, with their names and descriptions;
    // a file added to the scenarios is listed too.
    #[test]
    fn skills_list_gives_the_scenarios_of_codex_as_gasho_daemon_lists_them() {
        let scenarios = scenario::testing::with(&[scenario::testing::ADDED]);
        let listed = skills_list(&scenarios, &json!({ "cwds": ["/w"] }));
        assert_eq!(listed["data"][0]["cwd"], "/w");
        let got: Vec<(String, Option<String>)> = crate::codex_map::skills_of(&listed)
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        // compact comes first, as Codex's own.
        assert_eq!(got[0].0, "compact");
        let mut want: Vec<(String, Option<String>)> = scenarios
            .offered(Agent::Codex)
            .map(|s| (s.command(), Some(s.listed())))
            .collect();
        want.sort();
        assert_eq!(got[1..], want[..]);
        assert!(got.iter().any(|(n, _)| n == "mock:hello"));
    }

    // A scenario chosen from "/" goes to turn/start as gasho-daemon sends it: its text as typed, and the skill.
    #[tokio::test]
    async fn a_scenario_chosen_from_the_slash_runs_with_the_skill_that_gasho_daemon_gives_turn_start() {
        let (_dir, rpc, heard) = connected(true).await;
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        let listed = rpc.request("skills/list", json!({ "cwds": ["/w"] })).await.unwrap();
        let text = "/mock:error";
        let name = crate::codex_map::slash_name(text).unwrap();
        let path = crate::codex_map::skill_path(&listed, name).unwrap();
        let input = crate::codex_map::skill_input(text, &[], name, path);
        rpc.request("turn/start", json!({ "threadId": id, "input": input }))
            .await
            .unwrap();
        idle_after(&heard, 1).await;
        let h = heard.lock().unwrap().clone();
        let done = h.iter().find(|(m, _)| m == "turn/completed").unwrap();
        assert_eq!(done.1["turn"]["error"]["message"], scenario::testing::fail_message());
        // The skill chooses, whatever the text says.
        let input = crate::codex_map::skill_input("長い返事を", &[], "mock:error", path);
        rpc.request("turn/start", json!({ "threadId": id, "input": input }))
            .await
            .unwrap();
        idle_after(&heard, 2).await;
        let failed = heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p)| m == "turn/completed" && p["turn"]["status"] == "failed")
            .count();
        assert_eq!(failed, 2);
    }

    /// A thread of the mock, and a turn of `text` in it, to its end; what was heard.
    async fn turn_of(rpc: &CodexRpc, heard: &Heard, text: &str) -> String {
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": id, "input": [{ "type": "text", "text": text }] }),
        )
        .await
        .unwrap();
        idle_after(heard, 1).await;
        id
    }

    fn texts(heard: &Heard) -> Vec<String> {
        heard
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage")
            .map(|(_, p)| p["item"]["text"].as_str().unwrap().to_string())
            .collect()
    }

    // The question is item/tool/requestUserInput: gasho-daemon shows it as Gasho's card of a question, and its answer
    // (as gasho-daemon gives it) is what the turn goes on with; refused, the turn ends there.
    #[tokio::test]
    async fn the_question_is_requested_as_user_input_shown_as_gashos_card_and_its_answer_is_quoted_after_it() {
        use gasho_protocol::PermissionDecision::{Allow, Deny};
        for decision in [Allow, Deny] {
            let cards: Arc<Mutex<Vec<gasho_protocol::PermissionRequestInfo>>> = Arc::default();
            let c = cards.clone();
            let (_dir, rpc, heard) = connected_with(move |id, method, params| {
                let r = crate::codex_map::request_of(id, method, params, None, 0).expect("a request Gasho shows");
                c.lock().unwrap().push(r.info.clone());
                let answers = [gasho_protocol::QuestionAnswer {
                    picked: vec![gasho_protocol::Int(2)],
                    text: None,
                }];
                crate::codex_map::reply_of(&r, decision, Some(&answers)).unwrap()
            })
            .await;
            turn_of(&rpc, &heard, "/mock:question").await;
            let card = cards.lock().unwrap()[0].clone();
            assert_eq!(card.tool_name, "AskUserQuestion");
            let q = &card.questions.unwrap()[0];
            assert_eq!(q.question, "調べたことを、どの形でまとめますか？");
            assert_eq!(q.header.as_deref(), Some("まとめ方"));
            assert_eq!(q.options.len(), 3);
            assert!(
                heard.lock().unwrap().iter().any(|(m, p)| m == "thread/status/changed"
                    && p["status"]["activeFlags"] == json!(["waitingOnUserInput"]))
            );
            let t = texts(&heard);
            if decision == Allow {
                assert!(t[1].starts_with("「文章」でまとめます。"), "{t:?}");
                assert!(t.last().unwrap().contains("答え：文章"), "{t:?}");
            } else {
                assert_eq!(t.last().unwrap(), scenario::UNANSWERED_TEXT);
                assert_eq!(t.len(), 2);
            }
        }
    }

    // The images: the PNG written in the thread's folder before the text that shows it, and nothing shown of it.
    #[tokio::test]
    async fn the_images_write_the_png_in_the_folder_of_the_thread_before_the_text() {
        let (dir, rpc, heard) = connected(true).await;
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let t = rpc.request("thread/start", json!({ "cwd": work })).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": id, "input": [{ "type": "text", "text": "画像を見せて" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 1).await;
        assert_eq!(
            std::fs::read(work.join("gasho-mock/mock-image.png")).unwrap(),
            scenario::IMAGE
        );
        let t = texts(&heard);
        assert!(matches!(&t[..], [one] if one.contains("![モックが書いた 4 色の帯の画像](gasho-mock/mock-image.png)")));
    }

    // The wait is a commandExecution of `gasho-daemon session wait`, which gasho-daemon reads as the command the agent
    // wrote (codex_sessions.rs) and takes as what the session waits for (daemon/awaiting.rs); then the long text.
    #[tokio::test]
    async fn the_wait_is_a_command_that_gasho_daemon_reads_as_session_wait() {
        let (_dir, rpc, heard) = connected(true).await;
        let thread = turn_of(&rpc, &heard, "/mock:wait").await;
        let h = heard.lock().unwrap().clone();
        let waits: Vec<(String, String)> = h
            .iter()
            .filter(|(m, p)| m == "item/started" && p["item"]["type"] == "commandExecution")
            .filter_map(|(_, p)| crate::codex_sessions::command_of(&p["item"]))
            .filter_map(|c| crate::daemon::awaiting::wait_of_command(&c))
            .collect();
        assert_eq!(
            waits,
            [(
                "CI（ci.yml）の結果".to_string(),
                "落ちたら直して push し直す".to_string()
            )]
        );
        let done = h
            .iter()
            .find(|(m, p)| {
                m == "item/completed"
                    && p["item"]["command"]
                        .as_str()
                        .is_some_and(|c| c.contains("session wait"))
            })
            .unwrap();
        assert_eq!(done.1["item"]["status"], "completed");
        assert!(done.1["item"]["aggregatedOutput"].as_str().unwrap().contains(&thread));
        let last = texts(&heard).pop().unwrap();
        assert!(last.lines().filter(|l| l.starts_with("- ")).count() >= 3, "{last}");
    }

    // A command with a quote is wrapped as Codex wraps it, and read back whole.
    #[test]
    fn a_command_is_wrapped_as_codex_wraps_it_and_unwrapped_whole() {
        for c in [
            "ls",
            "gasho-daemon session wait --for 'a b' --then \"c\"",
            "echo '$HOME' `x` \\",
        ] {
            assert_eq!(crate::codex_map::unwrapped(&wrapped(c)).as_deref(), Some(c), "{c}");
        }
    }

    // The screens: a thread given the screen tools in mcp_servers.gasho (thread/start) calls them over gasho-daemon's
    // control socket with its key, as mcpToolCall items with the answer's content; a refusal fails the item and ends
    // the turn. A thread given none says so.
    #[tokio::test]
    async fn the_screen_tools_go_to_the_control_socket_as_mcp_tool_calls_and_a_refusal_ends_the_turn() {
        use super::super::screen::testing::{fake_daemon, refused_answer, shot_answer};
        let d = fake_daemon(vec![shot_answer(), refused_answer("利用者が断りました。")]);
        let mcp = crate::session_args::GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                screen: true,
                ..crate::mcp::Tools::ALL
            },
            screen: None,
        }
        .with_screen(d.env.key.clone(), d.env.socket.clone().into());
        let (_dir, rpc, heard) = connected(true).await;
        let mut start = json!({ "cwd": "/w" });
        mcp.add_to_codex(&mut start);
        let t = rpc.request("thread/start", start).await.unwrap();
        let id = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": id, "input": [{ "type": "text", "text": "/mock:screen-operate" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 1).await;
        let asked: Vec<String> = d
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|a| a["tool"].as_str().unwrap().into())
            .collect();
        assert_eq!(asked, ["screen_screenshot", "screen_click"]);
        let h = heard.lock().unwrap().clone();
        let calls: Vec<&Value> = h
            .iter()
            .filter(|(m, p)| m == "item/completed" && p["item"]["type"] == "mcpToolCall")
            .map(|(_, p)| &p["item"])
            .collect();
        assert_eq!(calls[0]["tool"], "screen_screenshot");
        assert_eq!(calls[0]["status"], "completed");
        assert_eq!(calls[0]["result"]["content"][0]["type"], "image");
        assert!(crate::codex_map::tool_failed(calls[1]));
        let last = h
            .iter()
            .rfind(|(m, p)| m == "item/completed" && p["item"]["type"] == "agentMessage")
            .unwrap();
        assert_eq!(last.1["item"]["text"], super::super::screen::REFUSED_TEXT);

        // A thread given no screen tools.
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let other = t["thread"]["id"].as_str().unwrap().to_string();
        rpc.request(
            "turn/start",
            json!({ "threadId": other, "input": [{ "type": "text", "text": "/mock:screen" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 2).await;
        assert_eq!(d.asked.lock().unwrap().len(), 2);
        let h = heard.lock().unwrap().clone();
        let last = h
            .iter()
            .rfind(|(m, p)| {
                m == "item/completed" && p["threadId"] == other.as_str() && p["item"]["type"] == "agentMessage"
            })
            .unwrap();
        assert!(
            last.1["item"]["text"]
                .as_str()
                .unwrap()
                .contains("Gasho の画面の道具がありません")
        );
    }

    // 4rtofl/Gasho.Epic#1842
    #[tokio::test]
    async fn the_sandbox_and_approvals_of_a_thread_are_changed_as_codexs_and_told_as_it_is_loaded_again() {
        let (_dir, rpc, heard) = connected(true).await;
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].clone();
        assert_eq!(
            (&t["sandbox"]["type"], &t["approvalPolicy"], &t["approvalsReviewer"]),
            (&json!("workspaceWrite"), &json!("on-request"), &json!("user"))
        );
        let given = json!({ "threadId": id, "sandboxPolicy": { "type": "readOnly" }, "approvalPolicy": "untrusted",
            "approvalsReviewer": "auto_review" });
        let r = rpc.request("thread/settings/update", given).await.unwrap();
        assert_eq!(r, json!({}));
        // What is given later leaves it as it is.
        let fast = json!({ "threadId": id, "serviceTier": FAST_TIER });
        rpc.request("thread/settings/update", fast).await.unwrap();
        let told = || -> Vec<Value> {
            let heard = heard.lock().unwrap();
            let settings = heard.iter().filter(|(m, _)| m == "thread/settings/updated");
            settings.map(|(_, p)| p["threadSettings"].clone()).collect()
        };
        for _ in 0..200 {
            if told().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(told().len(), 2);
        for settings in told() {
            assert_eq!(settings["sandboxPolicy"], json!({ "type": "readOnly" }));
            assert_eq!(settings["approvalPolicy"], "untrusted");
            assert_eq!(settings["approvalsReviewer"], "auto_review");
        }
        let again = rpc.request("thread/resume", json!({ "threadId": id })).await.unwrap();
        assert_eq!(again["sandbox"], json!({ "type": "readOnly" }));
        assert_eq!(again["approvalPolicy"], "untrusted");
    }

    // 4rtofl/Gasho.Epic#1841
    #[tokio::test]
    async fn a_command_in_the_sandbox_ends_well_or_fails_with_what_the_environment_says() {
        let (_dir, rpc, _heard) = connected(true).await;
        let ran = rpc
            .request("command/exec", json!({ "command": ["/bin/true"] }))
            .await
            .unwrap();
        assert_eq!(ran["exitCode"], 0);
        assert_eq!(ran_in_sandbox(Some(String::new())), ran);
        let error = "bwrap: setting up uid map: Permission denied";
        assert_eq!(
            ran_in_sandbox(Some(error.into())),
            json!({ "exitCode": 1, "stdout": "", "stderr": error })
        );
    }

    // 4rtofl/Gasho.Daemon#585
    #[tokio::test]
    async fn fast_plan_a_goal_and_the_orchestration_tools_are_switched_as_codexs_and_told() {
        let (_dir, rpc, heard) = connected(true).await;
        let models = crate::codex_map::models_of(&rpc.request("model/list", json!({})).await.unwrap());
        assert!(models[0].fast);
        let t = rpc.request("thread/start", json!({ "cwd": "/w" })).await.unwrap();
        let id = t["thread"]["id"].clone();
        assert_eq!(
            (&t["serviceTier"], &t["collaborationMode"]["mode"]),
            (&json!("default"), &json!("default"))
        );
        let told = async |n: usize, text: &str| {
            let input = json!([{ "type": "text", "text": text }]);
            rpc.request("turn/start", json!({ "threadId": id, "input": input }))
                .await
                .unwrap();
            idle_after(&heard, n).await;
            texts(&heard).last().unwrap().clone()
        };
        let first = told(1, "/mock:switches").await;
        assert!(
            first.contains("- Plan：オフ\n- Fast：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"),
            "{first}"
        );

        let set = async |method: &str, mut params: Value| {
            params["threadId"] = id.clone();
            rpc.request(method, params).await.unwrap()
        };
        set("thread/settings/update", json!({ "serviceTier": FAST_TIER })).await;
        let plan = json!({ "collaborationMode": { "mode": "plan", "settings": {} } });
        set("thread/settings/update", plan).await;
        set(
            "thread/goal/set",
            json!({ "objective": "試験をすべて通す", "status": "active" }),
        )
        .await;
        set("thread/unsubscribe", json!({})).await;
        // Loaded again with the tools, as gasho-daemon gives them to a thread that has started.
        let mcp = crate::session_args::GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                orchestration: true,
                ..crate::mcp::Tools::ALL
            },
            screen: None,
        }
        .with_screen("key".into(), "/s".into());
        let mut with = json!({});
        mcp.add_to_codex(&mut with);
        let again = set("thread/resume", with).await;
        assert_eq!(
            (&again["serviceTier"], &again["collaborationMode"]["mode"]),
            (&json!(FAST_TIER), &json!("plan"))
        );
        let then = told(2, "/mock:switches").await;
        assert!(
            then.contains("- Plan：オン\n- Fast：オン\n- ゴール：試験をすべて通す\n- オーケストレーションの道具：あり"),
            "{then}"
        );

        // It leaves Plan by itself, and tells so.
        let left = told(3, "/mock:leave-plan").await;
        assert!(left.contains("- Plan：オフ\n- Fast：オン"), "{left}");
        let h = heard.lock().unwrap();
        let settings: Vec<&Value> = h
            .iter()
            .filter(|(m, _)| m == "thread/settings/updated")
            .map(|(_, p)| &p["threadSettings"])
            .collect();
        assert_eq!(settings.len(), 3);
        assert_eq!(settings[2]["collaborationMode"]["mode"], "default");
        use crate::orchestration::access::Access;
        assert_eq!(Access::of_codex(settings[2]), Access::Edit);
    }

    // 4rtofl/Gasho.Daemon#501
    #[tokio::test]
    async fn the_orchestration_tools_go_to_the_control_socket_and_a_thread_without_them_gives_nothing() {
        use super::super::orchestration::{NO_TOOLS_TEXT, testing};
        use crate::orchestration::access::Access;
        let d = testing::daemon();
        let mcp = crate::session_args::GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                orchestration: true,
                ..crate::mcp::Tools::ALL
            },
            screen: None,
        }
        .with_screen(d.env.key.clone(), d.env.socket.clone().into());
        let (_dir, rpc, heard) = connected(true).await;
        let mut start = json!({ "cwd": "/w" });
        mcp.add_to_codex(&mut start);
        let t = rpc.request("thread/start", start).await.unwrap();
        // It may give work that changes files.
        assert_eq!(Access::of_codex(&t), Access::Edit);
        rpc.request(
            "turn/start",
            json!({ "threadId": t["thread"]["id"], "input": [{ "type": "text", "text": "/mock:orchestrate-ask" }] }),
        )
        .await
        .unwrap();
        idle_after(&heard, 1).await;
        testing::check_turn(&d, texts(&heard).last().unwrap());

        let (_dir, rpc, heard) = connected(true).await;
        turn_of(&rpc, &heard, "/mock:orchestrate-ask").await;
        assert_eq!(texts(&heard).last().unwrap(), NO_TOOLS_TEXT);
    }
}
