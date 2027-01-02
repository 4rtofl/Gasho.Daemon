// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The shells of the sessions' folders, in terminals of browsers' panels (4rtofl/Gasho.Epic#84, #100): one login shell
// per folder, run by gasho-terminal-host as the sessions' terminals are (terminal.rs), so that it outlives the panels,
// the browsers and restarts of gasho-daemon. Their sockets are in the state folder's shells/, apart from the sessions'
// terminals/: the list of sessions, `gasho-daemon attach` and the clean-ups of sessions never see them.
//
// The Gasho server names each terminal (one browser's panel) that it opens; the daemon attaches each to the shell of
// its session's folder with a connection of its own (`attach`), so two browsers on one folder are two viewers of one
// shell, and the shell takes the size of the one opened last. A terminal's output goes to the Gasho server gathered
// (OUTPUT_GATHER, at most OUTPUT_CHUNK a message). While the Gasho server's connection has much waiting to be written
// (PENDING_LIMIT), output is dropped, and the screen sent again (`reset`) once it has gone; the Gasho server asks the
// same for a slow browser (terminal.redraw). Keys are never logged: only that a terminal opened, closed or ended.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_os::ipc::{LocalStream, OwnedReadHalf, OwnedWriteHalf};
use gasho_protocol::{DaemonToHub, Int};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::host_lines::{HOST_LINE_LIMIT, HostLine, HostLines};
use crate::log;
use crate::managed::random_hex;
use crate::terminal::{HostHello, TerminalStart, Terminals};
use crate::util::shown;

/// The shells that may run on one working server at a time (those that exited and still show their end are not
/// counted).
pub const MAX_SHELLS: usize = 8;
/// How long output is gathered before it is sent.
const OUTPUT_GATHER: Duration = Duration::from_millis(20);
/// The most text one terminal.output carries.
const OUTPUT_CHUNK: usize = 64 * 1024;
/// The most keys one terminal.input carries.
const INPUT_LIMIT: usize = 64 * 1024;
/// Output is dropped while this much waits to be written to the Gasho server, and drawn again once half of it has gone.
const PENDING_LIMIT: usize = 4 * 1024 * 1024;
/// How often a terminal whose output was dropped looks whether it may draw again.
const PENDING_CHECK: Duration = Duration::from_millis(100);
/// How long the shell's host may take to take a terminal: with the 5 s of the `hello` before it, less than the 15 s the
/// Gasho server waits for terminal.opened.
const ATTACH_WAIT: Duration = Duration::from_secs(8);

/// Shown instead of a screen whose line from the host is longer than HOST_LINE_LIMIT.
const TOO_LARGE: &str = "画面が大きすぎて描けません。\r\n";

const NO_SESSION: &str = "セッションが見つかりません。";
const LOST: &str = "シェルの端末との接続が切れました。";
const NO_ANSWER: &str = "シェルが応答していません。少し待って、もう一度開いてください。";

fn not_attached(e: impl std::fmt::Display) -> String {
    format!("シェルの端末につなげませんでした: {e}")
}

fn too_many() -> String {
    format!(
        "この working server で開けるシェルは {MAX_SHELLS} つまでです。ほかのフォルダーのシェルを終了してください。"
    )
}

/// The sizes the Gasho server lets through: 2 to 500 columns, 1 to 200 rows.
fn clamp_size(cols: i64, rows: i64) -> (u16, u16) {
    (cols.clamp(2, 500) as u16, rows.clamp(1, 200) as u16)
}

/// The name of the shell of `cwd`: its terminal's, and so its socket's. Its systemd scope's starts with it (scope_name).
pub fn shell_name(cwd: &str) -> String {
    let hash = Sha256::digest(cwd.as_bytes());
    let hex: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("gasho-shell-{hex}")
}

/// The name of the systemd scope one start of the shell `name` runs in, another each time: what was started from the
/// shell may run on after it, and keeps the scope, whose name no other can have meanwhile (4rtofl/Gasho.Epic#2200).
fn scope_name(name: &str) -> String {
    format!("{name}-{}", random_hex(8))
}

/// The user's shell, and its arguments: on macOS and Linux their login shell (SHELL, else the one the user database
/// names, else /bin/sh).
#[cfg(unix)]
fn login_shell(env: &IndexMap<String, String>) -> (String, Vec<String>) {
    let set = env.get("SHELL").cloned();
    let of_user = gasho_os::machine::login_shell();
    let shell = set.into_iter().chain(of_user).find(|s| s.starts_with('/'));
    (shell.unwrap_or_else(|| "/bin/sh".into()), vec!["-l".into()])
}

/// The user's shell, and its arguments: PowerShell, as Windows' own terminal opens it.
#[cfg(windows)]
fn login_shell(_: &IndexMap<String, String>) -> (String, Vec<String>) {
    let shell = gasho_os::process::power_shell();
    (shell.to_string_lossy().into_owned(), vec!["-NoLogo".into()])
}

/// Sends to the Gasho server.
pub type SendFn = Arc<dyn Fn(DaemonToHub) + Send + Sync>;
/// The bytes waiting to be written to the Gasho server (Hub::pending).
pub type PendingFn = Arc<dyn Fn() -> usize + Send + Sync>;

enum ToConn {
    Line(Value),
    Redraw,
    Close,
}

struct Conn {
    shell: String,
    tx: mpsc::UnboundedSender<ToConn>,
}

/// A terminal being opened (Shells::begin).
pub struct Opening {
    terminal: String,
    /// Tells it from another opening of the same id.
    token: Arc<()>,
}

pub struct Shells {
    terminals: Terminals,
    /// What the shells run with: the sessions' terminals' (managed::clean_env), nothing of gasho-daemon's settings.
    env: IndexMap<String, String>,
    send: SendFn,
    pending: PendingFn,
    /// The terminals attached, by the Gasho server's id.
    conns: Mutex<HashMap<String, Conn>>,
    /// Those being opened, by the same ids: one closed meanwhile is taken out, and then not attached.
    opening: Mutex<HashMap<String, Arc<()>>>,
    /// One shell starts at a time: two opens of one folder start one shell, and the limit is not passed.
    starting: tokio::sync::Mutex<()>,
}

impl Shells {
    /// `dir`: where the shells' sockets are (the state folder's shells/). `scopes: false` never puts them in a systemd
    /// scope (for tests).
    pub fn new(
        dir: PathBuf,
        env: IndexMap<String, String>,
        host: PathBuf,
        scopes: bool,
        send: SendFn,
        pending: PendingFn,
    ) -> Arc<Shells> {
        Arc::new(Shells {
            terminals: Terminals::in_dir(dir, env.clone(), host, scopes),
            env,
            send,
            pending,
            conns: Mutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            starting: tokio::sync::Mutex::new(()),
        })
    }

    fn opened(&self, terminal: &str, error: Option<String>) {
        (self.send)(DaemonToHub::TerminalOpened {
            terminal: terminal.to_string(),
            error,
        });
    }

    /// terminal.open, as soon as it comes: from now on a close finds `terminal`, though its session is still to be
    /// looked for and its shell to be started (open_begun).
    pub fn begin(&self, terminal: String) -> Opening {
        // The same id again: the terminal before it is detached first.
        self.close_quietly(&terminal);
        let token = Arc::new(());
        self.opening.lock().unwrap().insert(terminal.clone(), token.clone());
        Opening { terminal, token }
    }

    /// Whether the terminal is still to be opened: neither closed meanwhile, nor opened again.
    fn still_opening(&self, o: &Opening) -> bool {
        let opening = self.opening.lock().unwrap();
        opening.get(&o.terminal).is_some_and(|t| Arc::ptr_eq(t, &o.token))
    }

    /// Ends the opening: whether the terminal was still to be opened. Only then is terminal.open answered.
    fn end_opening(&self, o: &Opening) -> bool {
        let mut opening = self.opening.lock().unwrap();
        let still = opening.get(&o.terminal).is_some_and(|t| Arc::ptr_eq(t, &o.token));
        if still {
            opening.remove(&o.terminal);
        }
        still
    }

    fn refuse(&self, o: &Opening, error: String) {
        if self.end_opening(o) {
            self.opened(&o.terminal, Some(shown(&error)));
        }
    }

    /// Attaches the terminal of terminal.open to the shell of `cwd` (the folder of the session it names; None when
    /// there is no such session), starting the shell if there is none. Answered with terminal.opened, then the screen;
    /// one closed meanwhile is not attached, and gets no answer.
    pub async fn open_begun(self: &Arc<Self>, o: Opening, cwd: Option<String>, cols: i64, rows: i64) {
        let terminal = &o.terminal;
        let Some(cwd) = cwd else {
            return self.refuse(&o, NO_SESSION.into());
        };
        if !self.still_opening(&o) {
            return;
        }
        let (cols, rows) = clamp_size(cols, rows);
        let name = shell_name(&cwd);
        if let Err(e) = self.ensure_shell(&name, &cwd, cols, rows).await {
            log!("terminal {terminal}: could not open the shell of {cwd}: {e}");
            return self.refuse(&o, e);
        }
        // Attached, it would give the shell its size.
        if !self.still_opening(&o) {
            return;
        }
        match self.attach(&o, &name, cols, rows).await {
            Ok(true) => log!("terminal {terminal}: opened the shell of {cwd}"),
            Ok(false) => {}
            Err(e) => {
                log!("terminal {terminal}: could not attach to the shell of {cwd}: {e}");
                self.refuse(&o, e);
            }
        }
    }

    /// Opens a terminal whose session is known already.
    #[cfg(all(test, unix))]
    pub async fn open(self: &Arc<Self>, terminal: String, cwd: Option<String>, cols: i64, rows: i64) {
        let o = self.begin(terminal);
        self.open_begun(o, cwd, cols, rows).await;
    }

    /// The shell `name` runs: one that answers is kept, one that exited is closed and started again. One that does not
    /// answer may run on (4rtofl/Gasho.Epic#1366): it is kept too, and the terminal refused.
    async fn ensure_shell(&self, name: &str, cwd: &str, cols: u16, rows: u16) -> Result<(), String> {
        // Asked before `starting` is taken: the wait for a slow host holds up no other terminal.
        if self.ask(name).await?.is_some_and(|h| h.exited.is_none()) {
            return Ok(());
        }
        let _one = self.starting.lock().await;
        // Another terminal may have started it meanwhile.
        match self.ask(name).await? {
            Some(h) if h.exited.is_none() => return Ok(()),
            Some(_) => self.close_host(name).await,
            None => {}
        }
        if self.terminals.running().await >= MAX_SHELLS {
            return Err(too_many());
        }
        if !std::path::Path::new(cwd).is_dir() {
            return Err(format!("セッションのフォルダーがありません: {cwd}"));
        }
        let (file, args) = login_shell(&self.env);
        let start = TerminalStart {
            name: name.to_string(),
            cwd: cwd.to_string(),
            file,
            args,
            env: self.env.clone(),
        };
        self.terminals
            .start_sized(start, &scope_name(name), cols, rows)
            .await
            .map(|_| ())
            .map_err(|e| format!("シェルを起動できませんでした: {e}"))
    }

    /// What the host of the shell `name` says about itself; None when there is none.
    async fn ask(&self, name: &str) -> Result<Option<HostHello>, String> {
        match self.terminals.hello(name).await {
            Ok(h) => Ok(Some(h)),
            Err(e) if e.is_gone() => Ok(None),
            Err(_) => Err(NO_ANSWER.into()),
        }
    }

    /// Closes the host of the shell `name`, and waits for its socket to go (a host that closes removes it).
    async fn close_host(&self, name: &str) {
        self.terminals.kill_terminal(name).await;
        let socket = self.terminals.socket_of(name);
        let end = Instant::now() + Duration::from_secs(2);
        while socket.exists() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Attaches the terminal to the shell `name`, and passes on what both say; false when it was closed meanwhile (the
    /// connection to the shell's host then ends here).
    async fn attach(self: &Arc<Self>, o: &Opening, name: &str, cols: u16, rows: u16) -> Result<bool, String> {
        let socket = self.terminals.socket_of(name);
        let c = LocalStream::connect(&socket).await.map_err(not_attached)?;
        let (read, mut write) = c.into_split();
        let mut lines = HostLines::new(read, HOST_LINE_LIMIT);
        let attach = json!({ "op": "attach", "cols": cols, "rows": rows });
        write
            .write_all(format!("{attach}\n").as_bytes())
            .await
            .map_err(not_attached)?;
        let first = tokio::time::timeout(ATTACH_WAIT, lines.next_line())
            .await
            .map_err(|_| NO_ANSWER.to_string())?
            .map_err(not_attached)?
            .ok_or_else(|| not_attached("the shell's terminal closed the connection"))?;
        let HostLine::Text(first) = first else {
            return Err(not_attached("a bad answer"));
        };
        let m: Value = serde_json::from_str(&first).map_err(|_| not_attached("a bad answer"))?;
        if m["ok"] != true {
            return Err(not_attached(m["error"].as_str().unwrap_or("refused")));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let terminal = o.terminal.clone();
        {
            let mut conns = self.conns.lock().unwrap();
            // While `conns` is held: a close (close_quietly) finds the terminal in `opening` or then in `conns`.
            if !self.end_opening(o) {
                return Ok(false);
            }
            let shell = name.to_string();
            conns.insert(terminal.clone(), Conn { shell, tx });
        }
        self.opened(&terminal, None);
        let me = self.clone();
        tokio::spawn(async move {
            let end = me.pass(&terminal, lines, write, rx).await;
            let mut conns = me.conns.lock().unwrap();
            // Unless a terminal of the same id took its place meanwhile.
            if let Some(Ended::Exit { code, error }) = end
                && conns.get(&terminal).is_some_and(|c| c.tx.is_closed())
            {
                conns.remove(&terminal);
                drop(conns);
                (me.send)(DaemonToHub::TerminalExit {
                    terminal,
                    code: code.map(Int),
                    error,
                });
            }
        });
        Ok(true)
    }

    /// Passes the shell's output to the Gasho server and the terminal's keys, sizes and redraws to the shell, until
    /// either ends.
    async fn pass(
        &self,
        terminal: &str,
        mut lines: HostLines<OwnedReadHalf>,
        mut write: OwnedWriteHalf,
        mut rx: mpsc::UnboundedReceiver<ToConn>,
    ) -> Option<Ended> {
        let mut out = Output {
            terminal: terminal.to_string(),
            buf: String::new(),
            // The first output is the screen as it is.
            reset: true,
            send: self.send.clone(),
        };
        // Output is not passed on until the screen comes again: after a redraw, or while too much waits.
        let mut waiting_reset = false;
        let mut dropped = false;
        let mut flush_at: Option<Instant> = None;
        let mut check = tokio::time::interval(PENDING_CHECK);
        let ended = loop {
            tokio::select! {
                line = lines.next_line() => {
                    let line = match line {
                        Ok(Some(HostLine::Text(line))) => line,
                        // Only a screen can be so long: the first one, or one asked for again. It is told instead of
                        // drawn, and what follows it is passed on.
                        Ok(Some(HostLine::TooLong)) => {
                            log!("terminal {terminal}: its screen is too large to draw");
                            waiting_reset = false;
                            dropped = false;
                            flush_at = None;
                            out.buf = TOO_LARGE.into();
                            out.reset = true;
                            out.flush();
                            continue;
                        }
                        Ok(None) | Err(_) => {
                            out.flush();
                            break Ended::Exit { code: None, error: Some(LOST.into()) };
                        }
                    };
                    let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Some(text) = m["out"].as_str() {
                        if m["reset"] == true {
                            waiting_reset = false;
                            dropped = false;
                            out.buf.clear();
                            out.reset = true;
                        }
                        if waiting_reset || dropped {
                            continue;
                        }
                        if (self.pending)() > PENDING_LIMIT {
                            dropped = true;
                            out.buf.clear();
                            flush_at = None;
                            continue;
                        }
                        out.buf.push_str(text);
                        if out.buf.len() >= OUTPUT_CHUNK {
                            out.flush();
                            flush_at = None;
                        } else if flush_at.is_none() {
                            flush_at = Some(Instant::now() + OUTPUT_GATHER);
                        }
                    }
                    if let Some(exit) = m.get("exit") {
                        out.flush();
                        break exit_of(exit);
                    }
                }
                cmd = rx.recv() => match cmd {
                    Some(ToConn::Line(v)) => {
                        if write.write_all(format!("{v}\n").as_bytes()).await.is_err() {
                            break Ended::Exit { code: None, error: Some(LOST.into()) };
                        }
                    }
                    Some(ToConn::Redraw) => {
                        out.buf.clear();
                        flush_at = None;
                        waiting_reset = true;
                        let _ = write.write_all(b"{\"redraw\":true}\n").await;
                    }
                    Some(ToConn::Close) | None => break Ended::Closed,
                },
                _ = async { tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)).await }, if flush_at.is_some() => {
                    out.flush();
                    flush_at = None;
                }
                _ = check.tick(), if dropped && !waiting_reset => {
                    if (self.pending)() <= PENDING_LIMIT / 2 {
                        waiting_reset = true;
                        let _ = write.write_all(b"{\"redraw\":true}\n").await;
                    }
                }
            }
        };
        let _ = write.shutdown().await;
        Some(ended)
    }

    fn to_conn(&self, terminal: &str, m: ToConn) {
        if let Some(c) = self.conns.lock().unwrap().get(terminal) {
            let _ = c.tx.send(m);
        }
    }

    /// terminal.input: keys typed into the terminal, passed on as they are (never logged).
    pub fn input(&self, terminal: &str, data: String) {
        if data.len() <= INPUT_LIMIT {
            self.to_conn(terminal, ToConn::Line(json!({ "in": data })));
        }
    }

    /// terminal.resize: the terminal's size, which the shell takes while it is the one opened last.
    pub fn resize(&self, terminal: &str, cols: i64, rows: i64) {
        let (cols, rows) = clamp_size(cols, rows);
        self.to_conn(terminal, ToConn::Line(json!({ "resize": [cols, rows] })));
    }

    /// terminal.redraw: the screen again, `reset`.
    pub fn redraw(&self, terminal: &str) {
        self.to_conn(terminal, ToConn::Redraw);
    }

    fn close_quietly(&self, terminal: &str) -> bool {
        // `opening` first: a terminal goes from there to `conns` (attach).
        let opening = self.opening.lock().unwrap().remove(terminal);
        let conn = self.conns.lock().unwrap().remove(terminal);
        conn.map(|c| _ = c.tx.send(ToConn::Close)).is_some() || opening.is_some()
    }

    /// terminal.close: detaches the terminal; the shell runs on.
    pub fn close(&self, terminal: &str) {
        if self.close_quietly(terminal) {
            log!("terminal {terminal}: closed");
        }
    }

    /// terminal.end: ends the terminal's shell. Every terminal attached to it hears the end from its host, and gets
    /// terminal.exit.
    pub async fn end(&self, terminal: &str) {
        let shell = self.conns.lock().unwrap().get(terminal).map(|c| c.shell.clone());
        let Some(shell) = shell else { return };
        log!("terminal {terminal}: ended its shell");
        self.terminals.kill_terminal(&shell).await;
    }

    /// The connection to the Gasho server is new: the terminals of the one before are gone (the browsers open them
    /// again).
    pub fn close_all(&self) {
        // In this order, as close_quietly.
        self.opening.lock().unwrap().clear();
        let conns: Vec<Conn> = self.conns.lock().unwrap().drain().map(|(_, c)| c).collect();
        for c in conns {
            let _ = c.tx.send(ToConn::Close);
        }
    }
}

enum Ended {
    Exit { code: Option<i64>, error: Option<String> },
    Closed,
}

/// The end the host tells: the shell's code (128 + the signal that ended it, as shells tell it), none when it was
/// ended (terminal.end: the host tells -1).
fn exit_of(exit: &Value) -> Ended {
    let signal = exit["signal"].as_i64().filter(|s| *s != 0);
    let code = match signal {
        Some(s) => Some(128 + s),
        None => exit["code"].as_i64().filter(|c| *c >= 0),
    };
    Ended::Exit { code, error: None }
}

/// The output gathered for one terminal.
struct Output {
    terminal: String,
    buf: String,
    reset: bool,
    send: SendFn,
}

impl Output {
    fn flush(&mut self) {
        let all = std::mem::take(&mut self.buf);
        let mut rest = all.as_str();
        while !rest.is_empty() {
            let mut at = rest.len().min(OUTPUT_CHUNK);
            while !rest.is_char_boundary(at) {
                at -= 1;
            }
            let (data, tail) = rest.split_at(at);
            (self.send)(DaemonToHub::TerminalOutput {
                terminal: self.terminal.clone(),
                data: data.to_string(),
                reset: self.reset.then_some(true),
            });
            self.reset = false;
            rest = tail;
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
