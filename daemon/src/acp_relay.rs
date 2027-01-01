// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The relay of an agent over ACP (4rtofl/Gasho.Daemon#350): with the setting acp-relay, an agent of ACP (`agy acp`,
// `qwen --acp`, codex-acp) runs as the child of a relay, a process apart from gasho-daemon (`gasho-daemon acp-relay
// <config.json>`), which gasho-daemon reaches over a Unix socket in the state folder. gasho-daemon restarts (an update,
// the service stopped), and the agent and its turn go on: what the agent says meanwhile is kept by the relay, and given
// to the gasho-daemon that attaches next. The relay knows nothing of sessions: one agent's process may run several.
//
// As the terminals of Claude Code (terminal.rs), a relay is started in a session of its own (setsid) and, where the
// user's systemd runs, in a systemd scope of its own, so that it outlives gasho-daemon's service; and from the program
// of the version that started it (install::this_release_program), which an update keeps while it runs
// (self_update::versions_in reads the versions from the processes' command lines). A relay goes on as that version:
// gasho-daemon and the relay tell each other their protocol and version first, and a gasho-daemon that does not speak a
// relay's protocol stops it (`close`, which every version takes) and lets the session hibernate.
//
// What goes over the socket: lines of JSON. gasho-daemon's first line is `{"relay":{"op":"attach","protocol":…,
// "version":…}}` (or `{"relay":{"op":"close"}}`, to stop the relay); the relay answers with its Hello, then gives what
// it kept, and from then on the lines of JSON-RPC go both ways as they are. `{"relay":{"op":"detach"}}` lets the relay
// go on without gasho-daemon (it is ending), and `{"relay":{"op":"close"}}` ends the agent and the relay. A connection
// that ends without a word is taken as a detach (gasho-daemon was killed).
//
// What the relay keeps for the next gasho-daemon:
// - the answer to initialize, given in the Hello: the next one does not initialize again;
// - the requests gasho-daemon sent that are not answered yet (session/prompt, …), in the Hello by their numbers, which
//   the next one takes over; it numbers its own after every number used (nextId);
// - the agent's requests not answered yet (a permission, a question), given again to the next one;
// - what the agent said while nobody was attached: the answers in memory, and the updates in a file of its own (0600)
//   up to `keep` bytes. Past that, updates are left out (never the requests or the answers, or a turn would never end),
//   and the Hello says so (lost): the next gasho-daemon reads the conversation again, or says something is missing.
//
// The relay ends once the agent ends, or once told to close: it ends the agent (its input closes, then it is killed),
// and removes its socket, settings, what it kept and its log.
use std::collections::HashMap;
use std::io::{BufRead, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Child;
use tokio::sync::{Notify, mpsc};

use crate::acp_rpc::{AcpRpc, Answer, Handler, Reading};
use crate::log;
use crate::terminal::BoxFuture;
use crate::util::aside;

/// The protocol a relay speaks, and the oldest one this gasho-daemon speaks to.
pub const PROTOCOL: u64 = 1;
const OLDEST: u64 = 1;
/// How many bytes of updates a relay keeps in its file while nobody is attached: more than a turn says.
pub const KEEP: u64 = 256 << 20;
/// How long a new relay may take to answer, and an attach to be answered.
const START_WAIT: Duration = Duration::from_secs(10);
const ATTACH_WAIT: Duration = Duration::from_secs(10);
/// How long the agent may take to end once its input is closed, before it is killed.
const END_WAIT: Duration = Duration::from_secs(3);
/// How long a relay told to close may take to end, its agent with it (END_WAIT), before both are killed.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// How long what is to be sent to the gasho-daemon attached may take once the agent has ended.
const LAST_WAIT: Duration = Duration::from_secs(1);

/// A relay's settings, written by gasho-daemon beside its socket (`<name>.json`, 0600).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct RelayConfig {
    pub name: String,
    pub socket: PathBuf,
    /// Where it keeps the updates said while nobody is attached.
    pub kept: PathBuf,
    /// The agent: its program, words, folder and environment (nothing else).
    pub bin: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub env: IndexMap<String, String>,
    /// How many bytes of updates it keeps (KEEP).
    pub keep: u64,
}

impl RelayConfig {
    fn file(&self) -> PathBuf {
        self.socket.with_extension("json")
    }

    fn log(&self) -> PathBuf {
        self.socket.with_extension("log")
    }
}

/// The agent a relay runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentCommand {
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
}

/// What a relay says it speaks: its protocol, and the version of gasho-daemon it runs as.
#[derive(Clone, Debug, PartialEq)]
pub struct Speaks {
    pub protocol: u64,
    pub version: String,
}

impl Speaks {
    pub fn this() -> Speaks {
        Speaks {
            protocol: PROTOCOL,
            version: crate::daemon::DAEMON_VERSION.into(),
        }
    }
}

/// What a relay says first to the gasho-daemon that attaches.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub protocol: u64,
    #[serde(default)]
    pub version: String,
    /// The agent's process.
    #[serde(default)]
    pub pid: i64,
    /// The agent's answer to initialize, once it has given one.
    #[serde(default)]
    pub initialize: Option<Value>,
    /// The number to give the next request: after every number used.
    #[serde(default)]
    pub next_id: u64,
    /// The requests sent before (the messages), whose answers have not reached a gasho-daemon.
    #[serde(default)]
    pub inflight: Vec<Value>,
    /// Updates were left out since a gasho-daemon was last attached.
    #[serde(default)]
    pub lost: bool,
}

/// The words that start a relay: this release's gasho-daemon (install::this_release_program), as its version's folder
/// has it.
pub fn relay_command(program: &Path, config: &Path) -> Vec<String> {
    vec![
        program.to_string_lossy().into_owned(),
        "acp-relay".into(),
        config.to_string_lossy().into_owned(),
    ]
}

// ---- the relay ----

/// Listens on `socket`, which only its user may open (0600, in a folder that is 0700).
pub fn listen(socket: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = socket.parent() {
        private_dir(dir)?;
    }
    // A socket left behind by a relay that died: the name is new to each relay, so nobody else answers on it.
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Removes what a relay leaves: its socket, settings, what it kept and its log.
pub fn remove_files(cfg: &RelayConfig) {
    for f in [cfg.socket.clone(), cfg.file(), cfg.kept.clone(), cfg.log()] {
        let _ = std::fs::remove_file(f);
    }
}

/// How a relay ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    /// The agent ended (its output closed).
    AgentEnded,
    /// Told to close: the agent's input is closed.
    Closed,
}

/// The gasho-daemon attached.
struct Client {
    serial: u64,
    out: mpsc::UnboundedSender<String>,
    writing: tokio::task::JoinHandle<()>,
}

/// The updates kept in a file while nobody is attached: `<seq>\t<line>` each.
struct Kept {
    file: PathBuf,
    limit: u64,
    bytes: u64,
    out: Option<std::fs::File>,
}

impl Kept {
    /// Keeps an update; false when it does not fit.
    fn put(&mut self, seq: u64, line: &str) -> bool {
        let text = format!("{seq}\t{line}\n");
        if self.bytes + text.len() as u64 > self.limit {
            return false;
        }
        if self.out.is_none() {
            match std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(&self.file)
            {
                Ok(f) => self.out = Some(f),
                Err(e) => {
                    log!("could not keep what the agent said in {}: {e}", self.file.display());
                    return false;
                }
            }
        }
        let written = self.out.as_mut().is_some_and(|f| f.write_all(text.as_bytes()).is_ok());
        if written {
            self.bytes += text.len() as u64;
        }
        written
    }

    /// What was kept, in order; the file is emptied.
    fn take(&mut self) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        if self.out.take().is_some()
            && let Ok(f) = std::fs::File::open(&self.file)
        {
            for line in std::io::BufReader::new(f).lines().map_while(Result::ok) {
                if let Some((seq, text)) = line.split_once('\t')
                    && let Ok(seq) = seq.parse()
                {
                    out.push((seq, text.to_string()));
                }
            }
        }
        let _ = std::fs::remove_file(&self.file);
        self.bytes = 0;
        out
    }
}

struct State {
    client: Option<Client>,
    serials: u64,
    /// The number of the initialize sent on, and the agent's answer to it.
    init_id: Option<Value>,
    init: Option<Value>,
    next_id: u64,
    /// The requests sent on whose answers have reached no gasho-daemon (by their ids, as JSON).
    requests: IndexMap<String, Value>,
    /// The agent's requests not answered yet.
    asks: IndexMap<String, (u64, String)>,
    /// The answers said while nobody was attached.
    answers: Vec<(u64, String, String)>,
    kept: Kept,
    lost: bool,
    seq: u64,
}

struct Shared {
    state: Mutex<State>,
    /// To the agent's input; taken away to close it.
    to_agent: Mutex<Option<mpsc::UnboundedSender<String>>>,
    end: Mutex<Option<End>>,
    ended: Notify,
    speaks: Speaks,
    pid: i64,
}

impl Shared {
    fn finish(&self, end: End) {
        let mut e = self.end.lock().unwrap();
        if e.is_none() {
            *e = Some(end);
            self.ended.notify_one();
        }
    }

    fn to_agent(&self, line: &str) {
        if let Some(out) = self.to_agent.lock().unwrap().as_ref() {
            let _ = out.send(format!("{line}\n"));
        }
    }

    /// Ends the agent (its input closes) and the relay.
    fn close(&self) {
        self.to_agent.lock().unwrap().take();
        self.state.lock().unwrap().client.take();
        self.finish(End::Closed);
    }
}

fn key(id: &Value) -> String {
    id.to_string()
}

/// Relays the agent whose output and input these are to the gasho-daemons that attach on `listener`, until the agent
/// ends or the relay is told to close.
pub async fn serve<R, W>(
    agent_out: R,
    mut agent_in: W,
    listener: UnixListener,
    cfg: &RelayConfig,
    speaks: &Speaks,
    pid: i64,
) -> End
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            client: None,
            serials: 0,
            init_id: None,
            init: None,
            next_id: 1,
            requests: IndexMap::new(),
            asks: IndexMap::new(),
            answers: Vec::new(),
            kept: Kept {
                file: cfg.kept.clone(),
                limit: cfg.keep,
                bytes: 0,
                out: None,
            },
            lost: false,
            seq: 0,
        }),
        to_agent: Mutex::new(Some(tx)),
        end: Mutex::new(None),
        ended: Notify::new(),
        speaks: speaks.clone(),
        pid,
    });
    // To the agent, until the relay closes.
    tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if agent_in.write_all(line.as_bytes()).await.is_err() || agent_in.flush().await.is_err() {
                break;
            }
        }
        let _ = agent_in.shutdown().await;
    });
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(agent_out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                from_agent(&shared, line);
            }
            // What is still to be sent to the gasho-daemon attached goes, then its connection closes.
            let client = shared.state.lock().unwrap().client.take();
            if let Some(c) = client {
                drop(c.out);
                let _ = tokio::time::timeout(LAST_WAIT, c.writing).await;
            }
            shared.finish(End::AgentEnded);
        });
    }
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let shared = shared.clone();
                    tokio::spawn(async move { connection(shared, stream).await });
                }
                Err(e) => {
                    log!("the relay could not take a connection: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            _ = shared.ended.notified() => break,
        }
    }
    shared.end.lock().unwrap().unwrap_or(End::Closed)
}

/// A line the agent wrote: to the gasho-daemon attached, else kept for the next one.
fn from_agent(shared: &Shared, line: String) {
    let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&line) else {
        return;
    };
    let mut st = shared.state.lock().unwrap();
    st.seq += 1;
    let seq = st.seq;
    let id = m.get("id").filter(|id| !id.is_null());
    let attached = st.client.as_ref().map(|c| c.out.clone());
    let send = |line: &str| {
        if let Some(out) = &attached {
            let _ = out.send(format!("{line}\n"));
        }
    };
    match (m.get("method"), id) {
        // The agent asks: kept until it is answered, given again to each gasho-daemon that attaches meanwhile.
        (Some(_), Some(id)) => {
            st.asks.insert(key(id), (seq, line.clone()));
            send(&line);
        }
        (Some(_), None) => {
            if attached.is_some() {
                send(&line);
            } else if !st.kept.put(seq, &line) {
                st.lost = true;
            }
        }
        (None, Some(id)) => {
            let k = key(id);
            if st.init_id.as_ref() == Some(id)
                && let Some(result) = m.get("result")
            {
                st.init = Some(result.clone());
            }
            if attached.is_some() {
                st.requests.shift_remove(&k);
                send(&line);
            } else {
                st.answers.push((seq, k, line));
            }
        }
        (None, None) => {}
    }
}

/// A connection of a gasho-daemon: it attaches (or closes the relay), then speaks JSON-RPC to the agent through it.
async fn connection(shared: Arc<Shared>, stream: UnixStream) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    let Ok(Some(first)) = lines.next_line().await else {
        return;
    };
    let first: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
    match first.pointer("/relay/op").and_then(Value::as_str) {
        Some("close") => return shared.close(),
        Some("attach") => {}
        _ => return,
    }
    let (out, mut rx) = mpsc::unbounded_channel::<String>();
    let writing = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    });
    let serial = {
        let mut st = shared.state.lock().unwrap();
        st.serials += 1;
        let serial = st.serials;
        let hello = Hello {
            protocol: shared.speaks.protocol,
            version: shared.speaks.version.clone(),
            pid: shared.pid,
            initialize: st.init.clone(),
            next_id: st.next_id,
            inflight: st.requests.values().cloned().collect(),
            lost: std::mem::take(&mut st.lost),
        };
        let _ = out.send(format!("{}\n", json!({ "relay": hello })));
        // What it kept, in the order the agent said it.
        let mut given: Vec<(u64, String)> = st.asks.values().cloned().collect();
        given.extend(st.kept.take());
        for (seq, k, line) in std::mem::take(&mut st.answers) {
            st.requests.shift_remove(&k);
            given.push((seq, line));
        }
        given.sort_by_key(|(seq, _)| *seq);
        for (_, line) in given {
            let _ = out.send(format!("{line}\n"));
        }
        // Another gasho-daemon attached before is let go.
        st.client = Some(Client { serial, out, writing });
        serial
    };
    let mine = |st: &State| st.client.as_ref().is_some_and(|c| c.serial == serial);
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(op) = m.get("relay").and_then(|r| r.get("op")).and_then(Value::as_str) {
            match op {
                // Only the gasho-daemon attached closes the relay so: one let go of is not.
                "close" if mine(&shared.state.lock().unwrap()) => return shared.close(),
                "detach" => break,
                _ => {}
            }
            continue;
        }
        let id = m.get("id").filter(|id| !id.is_null());
        match (m.get("method").and_then(Value::as_str), id) {
            (Some(method), Some(id)) => {
                let mut st = shared.state.lock().unwrap();
                // Answered by the relay once the agent has: an agent is initialized once.
                if method == "initialize"
                    && let Some(init) = st.init.clone()
                {
                    if let Some(c) = st.client.as_ref().filter(|c| c.serial == serial) {
                        let _ = c
                            .out
                            .send(format!("{}\n", json!({ "jsonrpc": "2.0", "id": id, "result": init })));
                    }
                    continue;
                }
                if method == "initialize" {
                    st.init_id = Some(id.clone());
                }
                if let Some(n) = id.as_u64() {
                    st.next_id = st.next_id.max(n + 1);
                }
                st.requests.insert(key(id), Value::Object(m.clone()));
            }
            (None, Some(id)) => {
                shared.state.lock().unwrap().asks.shift_remove(&key(id));
            }
            _ => {}
        }
        shared.to_agent(&line);
    }
    // Detached, or the connection ended: what the agent says from now on is kept.
    let mut st = shared.state.lock().unwrap();
    if mine(&st) {
        st.client = None;
    }
}

/// `gasho-daemon acp-relay <config.json>`: runs the agent of the settings and relays it, until it ends.
pub fn main(args: &[String]) -> i32 {
    let Some(file) = args.first() else {
        eprintln!("usage: gasho-daemon acp-relay <config.json>");
        return 2;
    };
    let cfg: RelayConfig = match std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("cannot read {file}: {e}");
            return 1;
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let code = rt.block_on(async {
        let listener = match listen(&cfg.socket) {
            Ok(l) => l,
            Err(e) => {
                log!("the relay cannot listen on {}: {e}", cfg.socket.display());
                return 1;
            }
        };
        let mut child = match tokio::process::Command::new(&cfg.bin)
            .args(&cfg.args)
            .current_dir(&cfg.cwd)
            .env_clear()
            .envs(&cfg.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                log!("the relay cannot start {}: {e}", cfg.bin);
                return 1;
            }
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill().await;
            return 1;
        };
        let pid = child.id().map_or(0, i64::from);
        log!(
            "the relay {} runs {} {} (pid {pid})",
            cfg.name,
            cfg.bin,
            cfg.args.join(" ")
        );
        let end = serve(stdout, stdin, listener, &cfg, &Speaks::this(), pid).await;
        if end == End::Closed && tokio::time::timeout(END_WAIT, child.wait()).await.is_err() {
            log!("the agent did not end once its input was closed; killing it");
            let _ = child.kill().await;
        }
        let _ = child.wait().await;
        log!("the relay {} ends ({end:?})", cfg.name);
        0
    });
    remove_files(&cfg);
    code
}

// ---- gasho-daemon's side ----

/// Starts a relay of these settings (written beside its socket): a process of its own, in tests the relay in this
/// process (None). Resolves once it is started; the relay is waited for after.
pub type Launch = Arc<dyn Fn(RelayConfig) -> BoxFuture<'static, Result<Option<Child>, String>> + Send + Sync>;

/// `command` as it runs in a systemd user scope of its own named so (SessionTerminal::in_own_scope).
pub type Scope = Arc<dyn Fn(String, Vec<String>) -> BoxFuture<'static, Vec<String>> + Send + Sync>;

/// Starts relays as processes of their own: `program acp-relay <config.json>` with `env`, in a session of its own (setsid)
/// and in a scope of its own, writing its log beside its socket.
pub fn process_launch(program: PathBuf, env: IndexMap<String, String>, scope: Scope) -> Launch {
    Arc::new(move |cfg: RelayConfig| {
        let (program, env, scope) = (program.clone(), env.clone(), scope.clone());
        Box::pin(async move {
            let command = scope(
                format!("gasho-acp-relay-{}", cfg.name),
                relay_command(&program, &cfg.file()),
            )
            .await;
            let log = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(cfg.log())
                .map_err(|e| e.to_string())?;
            let mut cmd = tokio::process::Command::new(&command[0]);
            cmd.args(&command[1..])
                .env_clear()
                .envs(&env)
                .stdin(std::process::Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?)
                .stderr(log);
            // SAFETY: setsid() in the child before exec: the relay is a session of its own, so that it outlives
            // gasho-daemon.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            // Once dropped, it is not waited for: the relay runs on, and tokio reaps it when it ends.
            cmd.spawn().map(Some).map_err(|e| e.to_string())
        })
    })
}

/// Why gasho-daemon could not attach to a relay.
#[derive(Debug)]
pub enum AttachError {
    /// Nobody listens on its socket: the relay ended (what it left is removed).
    Gone,
    /// It speaks a protocol this gasho-daemon does not: stop it (Relays::stop).
    Unsupported(Box<Hello>),
    Failed(String),
}

/// A connection to a relay just attached to: what it said, and the answers taken over by their numbers. What the relay
/// gives again is read once `reading` goes.
pub struct Attached {
    pub rpc: Arc<AcpRpc>,
    pub hello: Hello,
    pub adopted: HashMap<u64, Answer>,
    pub reading: Reading,
}

/// The relays of one kind of agent, in a folder of their own of the state folder.
pub struct Relays {
    dir: PathBuf,
    launch: Launch,
    keep: u64,
}

impl Relays {
    pub fn new(dir: PathBuf, launch: Launch) -> Relays {
        Relays {
            dir,
            launch,
            keep: KEEP,
        }
    }

    /// Relays that keep `keep` bytes of updates while nobody is attached (the tests' small one).
    #[cfg(test)]
    pub fn keeping(mut self, keep: u64) -> Relays {
        self.keep = keep;
        self
    }

    fn socket_of(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.sock"))
    }

    fn config_of(&self, name: &str) -> RelayConfig {
        RelayConfig {
            name: name.into(),
            socket: self.socket_of(name),
            kept: self.dir.join(format!("{name}.kept")),
            keep: self.keep,
            ..RelayConfig::default()
        }
    }

    /// The relays whose sockets are here.
    pub fn names(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".sock").map(String::from))
            .collect();
        names.sort();
        names
    }

    /// Starts `command` in a new relay, and attaches to it: its name, and the connection; or why it did not start, as a
    /// line of the log has it (`util::aside`).
    pub async fn start(
        &self,
        agent: &'static str,
        command: AgentCommand,
        handler: Handler,
    ) -> Result<(String, Arc<AcpRpc>), String> {
        private_dir(&self.dir).map_err(|e| format!("中継のフォルダーを作れませんでした：{e}"))?;
        // Short, for the path of its socket: few relays run at once.
        let name = format!("r{}", crate::managed::random_hex(4));
        let mut cfg = self.config_of(&name);
        // Unix sockets take a path of about 100 bytes at most (104 on macOS).
        if cfg.socket.as_os_str().len() > 100 {
            return Err(format!("中継のソケットのパスが長すぎます：{}", cfg.socket.display()));
        }
        cfg.bin = command.bin;
        cfg.args = command.args;
        cfg.cwd = command.cwd;
        cfg.env = command.env.into_iter().collect();
        let text = serde_json::to_string(&cfg).map_err(|e| e.to_string())?;
        crate::terminal::write_private(&cfg.file(), &format!("{text}\n")).map_err(|e| e.to_string())?;
        let relay = match (self.launch)(cfg.clone()).await {
            Ok(relay) => relay,
            Err(e) => {
                remove_files(&cfg);
                return Err(format!("中継を起動できませんでした：{e}"));
            }
        };
        let deadline = tokio::time::Instant::now() + START_WAIT;
        loop {
            if let Ok(stream) = UnixStream::connect(&cfg.socket).await {
                // A relay this gasho-daemon starts is of its own version.
                let e = match attach_over(agent, stream, handler.clone(), false).await {
                    Ok(a) => {
                        a.reading.go();
                        return Ok((name, a.rpc));
                    }
                    Err(AttachError::Failed(e)) => e,
                    Err(_) => "中継が答えませんでした。".into(),
                };
                self.give_up(&cfg, relay).await;
                return Err(e);
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The end of its log tells why (read before it is removed).
        let text = std::fs::read_to_string(cfg.log()).unwrap_or_default();
        let lines: Vec<&str> = text.trim().split('\n').collect();
        let tail = lines[lines.len().saturating_sub(5)..].join("\n");
        self.give_up(&cfg, relay).await;
        Err(format!(
            "中継が起動しませんでした{}",
            if tail.is_empty() {
                String::new()
            } else {
                // It has what the agent was given.
                format!("：\n{}", aside(tail))
            }
        ))
    }

    /// Ends a relay just started that is not used, and its agent, which gasho-daemon runs as its own child instead:
    /// told to close, and killed when it does not end by that.
    async fn give_up(&self, cfg: &RelayConfig, relay: Option<Child>) {
        self.stop(&cfg.name).await;
        if let Some(mut relay) = relay
            && tokio::time::timeout(CLOSE_WAIT, relay.wait()).await.is_err()
        {
            log!("the relay {} did not close; killing it and its agent", cfg.name);
            if let Some(pid) = relay.id().and_then(|pid| i32::try_from(pid).ok()) {
                // SAFETY: kill(2) only sends a signal. To the relay's process group, which its agent is in: the relay
                // leads a session of its own (process_launch), and is not reaped yet, so the number is still its.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
            let _ = relay.wait().await;
        }
        remove_files(cfg);
    }

    /// Attaches again to the relay `name`.
    pub async fn attach(&self, agent: &'static str, name: &str, handler: Handler) -> Result<Attached, AttachError> {
        let socket = self.socket_of(name);
        let stream = match UnixStream::connect(&socket).await {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                remove_files(&self.config_of(name));
                return Err(AttachError::Gone);
            }
            Err(e) => return Err(AttachError::Failed(format!("{}: {e}", socket.display()))),
        };
        attach_over(agent, stream, handler, true).await
    }

    /// Stops the relay `name`, and its agent: every version of the relay takes `close`.
    pub async fn stop(&self, name: &str) {
        match UnixStream::connect(self.socket_of(name)).await {
            Ok(mut c) => {
                let _ = c.write_all(crate::acp_rpc::RELAY_CLOSE.as_bytes()).await;
                let _ = c.shutdown().await;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                remove_files(&self.config_of(name));
            }
            Err(_) => {}
        }
    }
}

/// Attaches over a connection to a relay: says this gasho-daemon's protocol and version, and reads the relay's Hello.
/// `check`: refused when the relay speaks a protocol this one does not.
async fn attach_over(
    agent: &'static str,
    stream: UnixStream,
    handler: Handler,
    check: bool,
) -> Result<Attached, AttachError> {
    let (read, mut write) = stream.into_split();
    let first = json!({ "relay": { "op": "attach", "protocol": PROTOCOL, "version": crate::daemon::DAEMON_VERSION } });
    write
        .write_all(format!("{first}\n").as_bytes())
        .await
        .map_err(|e| AttachError::Failed(e.to_string()))?;
    let mut read = BufReader::new(read);
    let mut line = String::new();
    match tokio::time::timeout(ATTACH_WAIT, read.read_line(&mut line)).await {
        Ok(Ok(n)) if n > 0 => {}
        Ok(Ok(_)) => return Err(AttachError::Gone),
        Ok(Err(e)) => return Err(AttachError::Failed(e.to_string())),
        Err(_) => return Err(AttachError::Failed("中継が答えませんでした。".into())),
    }
    let hello: Hello = serde_json::from_str::<Value>(&line)
        .ok()
        .and_then(|v| serde_json::from_value(v.get("relay")?.clone()).ok())
        .ok_or_else(|| AttachError::Failed("中継の答えが読めませんでした。".into()))?;
    if check && !(OLDEST..=PROTOCOL).contains(&hello.protocol) {
        return Err(AttachError::Unsupported(Box::new(hello)));
    }
    let inflight: Vec<u64> = hello.inflight.iter().filter_map(|m| m.get("id")?.as_u64()).collect();
    let (rpc, adopted, reading) = AcpRpc::over_relay(agent, read, write, handler, hello.next_id, &inflight);
    Ok(Attached {
        rpc,
        hello,
        adopted,
        reading,
    })
}

#[cfg(test)]
pub(crate) mod tests;
