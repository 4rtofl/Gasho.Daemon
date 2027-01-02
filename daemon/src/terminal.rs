// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The terminals of the sessions that gasho-daemon starts (terminal.ts). Each session gets a small process of its own
// that runs Claude Code in a pseudo-terminal and keeps its screen: gasho-terminal-host (terminal-host/ in this
// repository) or, for sessions that the TypeScript gasho-daemon started, its Node.js terminal-host.ts. Both answer the
// same protocol (HOST_PROTOCOL 1) on a Unix socket in the state folder's terminals/, so this daemon reads the screens
// of, and types into, the terminals of every version before it. The terminal is a process apart from the daemon, so it
// outlives restarts of the daemon; where systemd runs for the user, it also gets a systemd scope of its own.
// The sessions that gasho-daemon 0.10 and before started run in zellij until they end (Zellij).
use std::collections::HashSet;
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use futures_util::future::join_all;
use gasho_os::ipc::{LocalStream, MAX_PATH_BYTES};
use gasho_os::process;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

use crate::host_lines::{HOST_LINE_LIMIT, HostLine, HostLines};
use crate::log;
use crate::managed::{NO_EXPANSION, scope_args, signal};
use crate::screen::{Screen, read_screen};
use crate::util::{Run, aside, filed, run, terminal_label};

/// The size of a terminal while nobody is attached: that of zellij's background sessions, which the screen readers know.
pub const TERMINAL_COLS: u16 = 50;
pub const TERMINAL_ROWS: u16 = 50;
/// Between two keys (the host waits this long after each).
const KEY_GAP: Duration = Duration::from_millis(25);
/// How long a new terminal may take to answer.
const HOST_START: Duration = Duration::from_secs(10);
/// How long a host that did not answer in HOST_START may take to end (it gives its program 3 s).
const HOST_END: Duration = Duration::from_secs(5);
/// How long a request may take (the keys of one request take KEY_GAP each on top).
const REQUEST: Duration = Duration::from_secs(15);
/// The pane that `zellij attach --create-background … -- <command>` creates.
const PANE: &str = "terminal_0";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What starts a session's terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalStart {
    pub name: String,
    pub cwd: String,
    pub file: String,
    pub args: Vec<String>,
    pub env: IndexMap<String, String>,
}

/// What a terminal host says about itself.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostHello {
    pub name: String,
    /// The program's PID (Claude Code's).
    pub pid: i64,
    pub cwd: String,
    pub started_at: f64,
    /// Set once the program has exited; the host keeps its last screen for a while.
    #[serde(default)]
    pub exited: Option<Value>,
    /// How many have the terminal open (`gasho-daemon attach`). Absent from a host started by an older gasho-daemon.
    #[serde(default)]
    pub viewers: Option<i64>,
}

/// The terminals of the sessions Gasho started, as the daemon uses them (SessionTerminals of terminal.ts). A trait, so
/// that tests can stand in for Claude Code.
pub trait SessionTerminal: Send + Sync {
    /// Starts a new session's terminal; resolves with the program's PID.
    fn start(&self, o: TerminalStart) -> BoxFuture<'_, Result<i64, String>>;
    fn screen<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Screen, String>>;
    fn keys<'a>(&'a self, name: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>>;
    fn paste<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>>;
    /// Closes the terminal: its program gets SIGHUP (then SIGKILL), and the host ends. Nothing happens if it is gone.
    fn kill<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()>;
    /// The built-in terminals that answer, with what each says about itself.
    fn live(&self) -> BoxFuture<'_, IndexMap<String, HostHello>>;
    /// What the built-in terminal `name` says about itself, if it answers.
    fn hello<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<HostHello>> {
        Box::pin(async move { self.live().await.shift_remove(name) })
    }
    /// The zellij sessions that run (none when zellij is not there).
    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>>;
    /// The terminal `name` is a zellij session of gasho-daemon 0.10 or before.
    fn use_zellij(&self, name: &str);
    /// `command` as it runs in a systemd user scope of its own named `name`, where the terminals get one (Codex's
    /// app-server, which must not stop with gasho-daemon's service); as it is elsewhere.
    fn in_own_scope<'a>(&'a self, _name: &'a str, command: Vec<String>) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move { command })
    }
}

/// Where the terminals keep their sockets, settings and logs: beside the daemon's registration.
pub fn terminals_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("terminals")
}

/// The terminal host beside this program (cargo builds them into the same folder, and the package puts them side by
/// side). It is also the status line's and the hook's command of the sessions (see launch.rs). From this program's real
/// path (this_release_program): through the service's `current`, a terminal would run from the version `current` links
/// to later, and the version that started it could be removed while it runs (Updater::prune keeps the versions
/// processes run from).
pub fn native_host() -> PathBuf {
    crate::install::this_release_program()
        .parent()
        .map(|d| d.join(gasho_os::fs::program_file("gasho-terminal-host")))
        .unwrap_or_else(|| PathBuf::from("gasho-terminal-host"))
}

/// Why a request to a terminal host failed: `kind` tells a socket nobody listens on (its host died) from a slow host.
#[derive(Debug)]
pub struct RequestError {
    pub kind: Option<ErrorKind>,
    pub message: String,
}

impl RequestError {
    /// The socket is not there, or nobody listens on it: its host is gone. Not so of a host that is slow to answer.
    pub fn is_gone(&self) -> bool {
        self.kind.is_some_and(nobody_listens)
    }
}

/// Whether connecting to a socket failed with `kind` because no host has it.
fn nobody_listens(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::ConnectionRefused | ErrorKind::NotFound)
}

impl From<RequestError> for String {
    fn from(e: RequestError) -> String {
        e.message
    }
}

/// A request to a terminal host (or the daemon's control socket), answered with one line of JSON.
pub async fn request(socket: &Path, req: &Value, timeout: Duration) -> Result<Value, RequestError> {
    let go = async {
        let mut c = LocalStream::connect(socket).await.map_err(|e| RequestError {
            kind: Some(e.kind()),
            message: format!("{}: {e}", socket.display()),
        })?;
        let line = format!("{req}\n");
        c.write_all(line.as_bytes()).await.map_err(|e| RequestError {
            kind: Some(e.kind()),
            message: e.to_string(),
        })?;
        let mut lines = HostLines::new(c, HOST_LINE_LIMIT);
        let line = lines.next_line().await.map_err(|e| RequestError {
            kind: Some(e.kind()),
            message: e.to_string(),
        })?;
        let answer = match line {
            Some(HostLine::Text(l)) => l,
            Some(HostLine::TooLong) => {
                return Err(RequestError {
                    kind: None,
                    message: format!("the answer from {} is too large", socket.display()),
                });
            }
            None => {
                return Err(RequestError {
                    kind: None,
                    message: format!("{} closed the connection", socket.display()),
                });
            }
        };
        serde_json::from_str::<Value>(&answer).map_err(|_| RequestError {
            kind: None,
            message: format!("a bad answer from {}", socket.display()),
        })
    };
    let res = tokio::time::timeout(timeout, go).await.map_err(|_| RequestError {
        kind: Some(ErrorKind::TimedOut),
        message: format!("no answer from {}", socket.display()),
    })??;
    if res.get("ok") == Some(&Value::Bool(true)) {
        Ok(res)
    } else {
        Err(RequestError {
            kind: None,
            message: res
                .get("error")
                .and_then(Value::as_str)
                .map_or_else(|| format!("{} refused the request", socket.display()), String::from),
        })
    }
}

/// The terminals of this machine, by name (Terminals of terminal.ts). Every call names the terminal.
pub struct Terminals {
    pub dir: PathBuf,
    env: IndexMap<String, String>,
    host: PathBuf,
    /// What systemd-run needs to start user scopes here, or None when it cannot (checked once; see scope_flags).
    scopes: OnceCell<Option<Vec<String>>>,
    /// Whether the terminal host runs here (checked once).
    host_runs: OnceCell<bool>,
}

impl Terminals {
    /// `env` is what the hosts run with; `scopes: false` never puts them in a systemd scope (for tests).
    pub fn new(state_dir: &Path, env: IndexMap<String, String>, host: PathBuf, scopes: bool) -> Terminals {
        Terminals::in_dir(terminals_dir(state_dir), env, host, scopes)
    }

    /// Terminals whose sockets are in `dir`: the shells of the folders (shells.rs) are kept apart from the sessions'.
    pub fn in_dir(dir: PathBuf, env: IndexMap<String, String>, host: PathBuf, scopes: bool) -> Terminals {
        let cell = OnceCell::new();
        if !scopes {
            let _ = cell.set(None);
        }
        Terminals {
            dir,
            env,
            host,
            scopes: cell,
            host_runs: OnceCell::new(),
        }
    }

    pub fn socket_of(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.sock"))
    }

    /// Starts `file args…` in `cwd` in a new terminal named `name`, in a systemd scope of its own where the user's
    /// systemd runs. Resolves with the program's PID once the terminal answers; fails (with the end of its log, as a line
    /// of the log has it: `util::aside`) if it does not. A terminal of that name that runs is left as it is, and the
    /// start refused.
    pub async fn start_terminal(&self, o: TerminalStart) -> Result<i64, String> {
        let scope = o.name.clone();
        self.start_sized(o, &scope, TERMINAL_COLS, TERMINAL_ROWS).await
    }

    /// `start_terminal` with the name of its systemd scope, and the size the terminal has while nobody is attached.
    pub async fn start_sized(&self, o: TerminalStart, scope: &str, cols: u16, rows: u16) -> Result<i64, String> {
        use gasho_os::fs::OpenPrivate;
        gasho_os::fs::create_private_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let socket = self.socket_of(&o.name);
        if socket.as_os_str().len() > MAX_PATH_BYTES {
            let label = terminal_label(&o.name);
            return Err(format!(
                "the path of the terminal's socket is too long: {}/{label}.sock",
                self.dir.display()
            ));
        }
        // Before any of the files is written: they are that terminal's.
        match LocalStream::connect(&socket).await {
            Err(e) if nobody_listens(e.kind()) => {}
            _ => return Err(format!("the terminal {} runs already", terminal_label(&o.name))),
        }
        let config = json!({
            "name": o.name,
            "cwd": o.cwd,
            "file": o.file,
            "args": o.args,
            "env": o.env,
            "socket": socket,
            "cols": cols,
            "rows": rows,
        });
        let config_file = self.dir.join(format!("{}.json", o.name));
        write_private(&config_file, &format!("{config}\n")).map_err(|e| e.to_string())?;
        let log_file = self.dir.join(format!("{}.log", o.name));
        let out = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .private()
            .open(&log_file)
            .map_err(|e| e.to_string())?;
        if !*self.host_runs.get_or_init(|| host_runs(&self.host)).await {
            return Err(format!("the terminal host {} does not run here", self.host.display()));
        }
        let host = [
            self.host.to_string_lossy().into_owned(),
            config_file.to_string_lossy().into_owned(),
        ];
        let command: Vec<String> = match self.scope_flags().await {
            Some(extra) => ["systemd-run".to_string()]
                .into_iter()
                .chain(scope_args(scope, extra))
                .chain(host)
                .collect(),
            None => host.to_vec(),
        };
        let mut cmd = tokio::process::Command::new(&command[0]);
        cmd.args(&command[1..])
            .env_clear()
            .envs(&self.env)
            .stdin(std::process::Stdio::null())
            .stdout(out.try_clone().map_err(|e| e.to_string())?)
            .stderr(out);
        let mut failed: Option<String> = None;
        // A session of its own (`detached` in Node.js), so that it outlives the daemon.
        let mut child = match process::spawn_session(&mut cmd) {
            Ok(c) => Some(c),
            Err(e) => {
                failed = Some(e.to_string());
                None
            }
        };
        let deadline = tokio::time::Instant::now() + HOST_START;
        while failed.is_none() && tokio::time::Instant::now() < deadline {
            if let Ok(h) = self.hello(&o.name).await {
                // Not waited for: the host runs on, and tokio reaps it when it ends.
                drop(child);
                return Ok(h.pid);
            }
            if let Some(c) = child.as_mut()
                && let Ok(Some(status)) = c.try_wait()
            {
                failed = Some(match (status.code(), process::signal_of(&status)) {
                    (Some(code), _) => format!("it exited (code {code})"),
                    (None, Some(sig)) => format!("it exited (signal {sig})"),
                    _ => "it exited".to_string(),
                });
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The end of its log tells why (read before closing it: a host that closes removes its log).
        let text = std::fs::read_to_string(&log_file).unwrap_or_default();
        let lines: Vec<&str> = text.trim().split('\n').collect();
        let tail = lines[lines.len().saturating_sub(5)..].join("\n");
        // The host started here, by its process: what answers under its name may be another.
        if failed.is_none()
            && let Some(c) = child.as_mut()
            && let Some(pid) = c.id()
        {
            signal(pid.into(), process::SIGTERM);
            if tokio::time::timeout(HOST_END, c.wait()).await.is_err() {
                let _ = c.kill().await;
            }
        }
        for f in [&socket, &config_file, &log_file] {
            let _ = std::fs::remove_file(f);
        }
        Err(format!(
            "the terminal {} did not start{}{}",
            terminal_label(&o.name),
            // Its host runs, and gave no answer in HOST_START; stdout has the line as it was.
            failed.map_or_else(|| filed(" (timeout)"), |f| format!(" ({f})")),
            if tail.is_empty() {
                String::new()
            } else {
                // What the host and its program said.
                format!(":\n{}", aside(tail))
            }
        ))
    }

    pub async fn hello(&self, name: &str) -> Result<HostHello, RequestError> {
        let v = request(&self.socket_of(name), &json!({ "op": "hello" }), Duration::from_secs(5)).await?;
        serde_json::from_value(v).map_err(|e| RequestError {
            kind: None,
            message: e.to_string(),
        })
    }

    /// The terminals that answer, with what each says about itself. A socket that nobody listens on any more (its
    /// host died) is removed; one whose host is only slow to answer is kept.
    pub async fn live(&self) -> IndexMap<String, HostHello> {
        let mut out = IndexMap::new();
        for name in self.names() {
            match self.hello(&name).await {
                Ok(h) => {
                    out.insert(name, h);
                }
                Err(e) if e.is_gone() => self.remove_left(&name),
                Err(_) => {}
            }
        }
        out
    }

    /// How many terminals run their program: one whose host is slow to answer is counted, one whose program has
    /// exited is not. All are asked at once, so that several slow ones take no longer than one. The files of the hosts
    /// that died are removed, as `live` does.
    pub async fn running(&self) -> usize {
        let names = self.names();
        let said = join_all(names.iter().map(|name| self.hello(name))).await;
        let mut running = 0;
        for (name, said) in names.iter().zip(said) {
            match said {
                Ok(h) if h.exited.is_some() => {}
                Err(e) if e.is_gone() => self.remove_left(name),
                _ => running += 1,
            }
        }
        running
    }

    /// The names of the sockets there are, in order.
    fn names(&self) -> Vec<String> {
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

    /// Removes what the host `name`, which died, left behind (its log tells why).
    fn remove_left(&self, name: &str) {
        for ext in ["sock", "json"] {
            let _ = std::fs::remove_file(self.dir.join(format!("{name}.{ext}")));
        }
    }

    pub async fn screen_of(&self, name: &str) -> Result<Screen, String> {
        let res = request(&self.socket_of(name), &json!({ "op": "screen" }), REQUEST).await?;
        Ok(read_screen(res.get("ansi").and_then(Value::as_str).unwrap_or("")))
    }

    pub async fn keys_to(&self, name: &str, keys: &[&str]) -> Result<(), String> {
        request(
            &self.socket_of(name),
            &json!({ "op": "keys", "keys": keys }),
            REQUEST + KEY_GAP * keys.len() as u32,
        )
        .await?;
        Ok(())
    }

    pub async fn paste_to(&self, name: &str, text: &str) -> Result<(), String> {
        request(&self.socket_of(name), &json!({ "op": "paste", "text": text }), REQUEST).await?;
        Ok(())
    }

    pub async fn kill_terminal(&self, name: &str) {
        let _ = request(&self.socket_of(name), &json!({ "op": "kill" }), Duration::from_secs(5)).await;
    }

    /// `command` in a systemd user scope of its own (`<name>.scope`) where the terminals get one (inOwnScope of
    /// terminal.ts).
    pub async fn in_own_scope(&self, name: &str, command: Vec<String>) -> Vec<String> {
        match self.scope_flags().await {
            Some(extra) => ["systemd-run".to_string()]
                .into_iter()
                .chain(scope_args(name, extra))
                .chain(command)
                .collect(),
            None => command,
        }
    }

    /// How systemd-run starts a user scope here that runs its command as it is given, "$" included (see
    /// NO_EXPANSION): each way is tried on a command that prints "$$", with --expand-environment=no first, then
    /// without it (systemd older than 254). None when neither prints it unchanged, or when there is no user manager
    /// (macOS): terminals then start without a scope of their own.
    async fn scope_flags(&self) -> Option<&[String]> {
        self.scopes
            .get_or_init(|| async {
                let env: Vec<(&str, &str)> = self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                for extra in [vec![NO_EXPANSION], vec![]] {
                    let mut args = vec!["--user", "--scope", "--quiet", "--collect"];
                    args.extend(extra.iter().copied());
                    args.extend(["--", "echo", "$$"]);
                    let o = Run {
                        timeout: Duration::from_secs(15),
                        env: &env,
                        clear_env: true,
                        ..Run::default()
                    };
                    if run("systemd-run", &args, &o).await.is_ok_and(|out| out.trim() == "$$") {
                        return Some(extra.into_iter().map(String::from).collect());
                    }
                }
                None
            })
            .await
            .as_deref()
    }
}

/// Whether the terminal host runs here: it prints its version.
async fn host_runs(host: &Path) -> bool {
    let o = Run {
        timeout: Duration::from_secs(10),
        ..Run::default()
    };
    match run(&host.to_string_lossy(), &["--version"], &o).await {
        Ok(_) => true,
        Err(e) => {
            log!(
                "the terminal host {} does not run here ({})",
                host.display(),
                e.logged()
            );
            false
        }
    }
}

/// Writes a file only its owner can read (0600), replacing what was there.
pub fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use gasho_os::fs::OpenPrivate;
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .private()
        .open(file)?;
    f.write_all(text.as_bytes())
}

/// Writes `text` to `file` (0600) through `<file>.tmp` renamed over it, so that a write that fails and a crash leave
/// the file as it was. The caller makes one call at a time for a file: two at once would write the same `<file>.tmp`.
pub fn replace_private(file: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    write_private(&tmp, text)?;
    std::fs::rename(&tmp, file)
}

/// Thin wrapper over the zellij CLI, for the sessions that gasho-daemon 0.10 and before started in zellij, until they
/// end. Every call names the session explicitly.
pub struct Zellij {
    env: Vec<(String, String)>,
}

impl Zellij {
    pub fn new(env: &IndexMap<String, String>) -> Zellij {
        Zellij {
            env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    async fn run(&self, args: &[&str]) -> Result<String, String> {
        let env: Vec<(&str, &str)> = self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let o = Run {
            timeout: Duration::from_secs(15),
            max_buffer: 4 * 1024 * 1024,
            env: &env,
            clear_env: true,
            ..Run::default()
        };
        run("zellij", args, &o).await.map_err(|e| e.message)
    }

    pub async fn available(&self) -> bool {
        self.run(&["--version"]).await.is_ok()
    }

    /// Names of sessions that are running (not the resurrectable, exited ones).
    pub async fn live_sessions(&self) -> HashSet<String> {
        let out = self
            .run(&["list-sessions", "--no-formatting"])
            .await
            .unwrap_or_default();
        out.lines()
            .filter(|l| !l.contains("EXITED"))
            .filter_map(|l| l.split_whitespace().next().map(String::from))
            .collect()
    }

    async fn screen(&self, session: &str) -> Result<Screen, String> {
        let ansi = self
            .run(&["--session", session, "action", "dump-screen", "-p", PANE, "--ansi"])
            .await?;
        Ok(read_screen(&ansi))
    }

    async fn paste(&self, session: &str, text: &str) -> Result<(), String> {
        self.run(&["--session", session, "action", "paste", "-p", PANE, text])
            .await
            .map(|_| ())
    }

    async fn keys(&self, session: &str, keys: &[&str]) -> Result<(), String> {
        let mut args = vec!["--session", session, "action", "send-keys", "-p", PANE];
        args.extend_from_slice(keys);
        self.run(&args).await.map(|_| ())
    }

    async fn kill(&self, session: &str) {
        let _ = self.run(&["kill-session", session]).await;
        let _ = self.run(&["delete-session", session]).await;
    }
}

/// The terminals of the sessions Gasho started: the built-in ones, and zellij for the sessions that gasho-daemon 0.10
/// and before started, until they end (`use_zellij` marks them when the daemon starts).
pub struct SessionTerminals {
    pub built_in: Terminals,
    pub zellij: Zellij,
    in_zellij: Mutex<HashSet<String>>,
}

impl SessionTerminals {
    pub fn new(built_in: Terminals, zellij: Zellij) -> SessionTerminals {
        SessionTerminals {
            built_in,
            zellij,
            in_zellij: Mutex::new(HashSet::new()),
        }
    }

    fn is_zellij(&self, name: &str) -> bool {
        self.in_zellij.lock().unwrap().contains(name)
    }
}

impl SessionTerminal for SessionTerminals {
    fn start(&self, o: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        Box::pin(self.built_in.start_terminal(o))
    }

    fn screen<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        Box::pin(async move {
            if self.is_zellij(name) {
                self.zellij.screen(name).await
            } else {
                self.built_in.screen_of(name).await
            }
        })
    }

    fn keys<'a>(&'a self, name: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if self.is_zellij(name) {
                self.zellij.keys(name, keys).await
            } else {
                self.built_in.keys_to(name, keys).await
            }
        })
    }

    fn paste<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if self.is_zellij(name) {
                self.zellij.paste(name, text).await
            } else {
                self.built_in.paste_to(name, text).await
            }
        })
    }

    fn kill<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.is_zellij(name) {
                self.zellij.kill(name).await;
            } else {
                self.built_in.kill_terminal(name).await;
            }
            self.in_zellij.lock().unwrap().remove(name);
        })
    }

    fn live(&self) -> BoxFuture<'_, IndexMap<String, HostHello>> {
        Box::pin(self.built_in.live())
    }

    fn hello<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<HostHello>> {
        Box::pin(async move { self.built_in.hello(name).await.ok() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async move {
            if self.zellij.available().await {
                self.zellij.live_sessions().await
            } else {
                HashSet::new()
            }
        })
    }

    fn use_zellij(&self, name: &str) {
        self.in_zellij.lock().unwrap().insert(name.to_string());
    }

    fn in_own_scope<'a>(&'a self, name: &'a str, command: Vec<String>) -> BoxFuture<'a, Vec<String>> {
        Box::pin(self.built_in.in_own_scope(name, command))
    }
}

#[cfg(all(test, unix))]
mod tests;
