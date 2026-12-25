// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The processes a plugin's daemon part runs with ctx.session.run (plugin API 1.31, 4rtofl/Gasho.Daemon#311): the agent
// of a session (claude, codex or agy), started by gasho-daemon with the environment of the session's account and
// connection (accounts.rs), which the daemon part never sees. The daemon part asks with "run" and talks to the process
// over its socket: what it writes comes as run.output, its stdin as run.input, and run.exit tells its end. Each runs in
// a process group of its own, which "run.stop", its time, and the end of the daemon part's process stop as a whole:
// SIGTERM, then SIGKILL after STOP. What is left of the group once the agent has ended is stopped the same way, so
// that nothing it started stays behind.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::{BoxFuture, FutureExt as _};
use gasho_protocol::{Int, ToHost, ToHostStream};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::log;

/// How long a process may take to end after SIGTERM before SIGKILL.
pub const STOP: Duration = Duration::from_secs(5);
/// How often a group that was asked to end is looked at.
const POLL: Duration = Duration::from_millis(20);
/// How long a process runs when the daemon part gives no time.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MIN_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Processes a daemon part runs at once.
pub const MAX_RUNS: usize = 16;
/// What is read of an output at a time, at most: one run.output.
const CHUNK: usize = 64 * 1024;

pub const TOO_MANY: &str = "同時に動かせるエージェントの数（16）を超えました。";
pub const STOPPED: &str = "動かす前に止められました。";
const SAME_ID: &str = "同じ番号のエージェントが動いています。";
const BAD_CWD: &str = "エージェントを動かすフォルダーは、working server にある絶対パスのフォルダーにしてください。";

/// How to run a session's agent: its program, and what it runs with in place of gasho-daemon's environment (the
/// session's account's and connection's). Never sent to the daemon part, nor logged.
#[derive(Clone)]
pub struct RunSpec {
    pub program: String,
    pub env: Vec<(String, String)>,
}

/// The way to run the agent of a session (by its id), or why it cannot run, for the person.
pub type RunOf = Arc<dyn Fn(String) -> BoxFuture<'static, Result<RunSpec, String>> + Send + Sync>;

/// A "run" of the daemon part.
#[derive(Debug)]
pub struct RunAsk {
    pub id: i64,
    pub session_id: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub stdin: bool,
    pub timeout_ms: Option<i64>,
}

enum Input {
    Data(String),
    End,
}

struct Running {
    input: Option<mpsc::UnboundedSender<Input>>,
    stop: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    running: HashMap<i64, Running>,
    /// The daemon part's process ended: nothing more starts.
    closed: bool,
}

/// Sends a message to the daemon part's process.
pub type SendFn = Arc<dyn Fn(ToHost) + Send + Sync>;

/// The runs of one process of a daemon part.
pub struct Runs {
    plugin: String,
    of: RunOf,
    /// Where a run without a `cwd` runs: the plugin's own data folder.
    data_dir: PathBuf,
    send: SendFn,
    state: Mutex<State>,
    /// How many run, for stop_all to wait on.
    count: watch::Sender<usize>,
}

impl Runs {
    pub fn new(plugin: &str, of: RunOf, data_dir: PathBuf, send: SendFn) -> Arc<Runs> {
        Arc::new(Runs {
            plugin: plugin.into(),
            of,
            data_dir,
            send,
            state: Mutex::new(State::default()),
            count: watch::Sender::new(0),
        })
    }

    fn exit(&self, id: i64, code: Option<i32>, error: Option<String>) {
        (self.send)(ToHost::RunExit {
            code: code.map(|c| Int(i64::from(c))),
            error,
            id: Int(id),
        });
    }

    /// Starts what `ask` asks for; its end is told with run.exit, also when it does not start.
    pub fn start(self: &Arc<Self>, ask: RunAsk) {
        let id = ask.id;
        let (input_tx, input) = mpsc::unbounded_channel();
        let (stop, stopped) = watch::channel(false);
        let refused = {
            let mut s = self.state.lock().unwrap();
            if s.closed {
                Some(STOPPED)
            } else if s.running.contains_key(&id) {
                Some(SAME_ID)
            } else if s.running.len() >= MAX_RUNS {
                Some(TOO_MANY)
            } else {
                let input_tx = ask.stdin.then_some(input_tx);
                s.running.insert(id, Running { input: input_tx, stop });
                self.count.send_replace(s.running.len());
                None
            }
        };
        if let Some(why) = refused {
            // Not ours to forget: the one running with the same id goes on.
            return self.exit(id, None, Some(why.into()));
        }
        let me = self.clone();
        tokio::spawn(async move {
            let (code, error) = match me.run(ask, input, stopped).await {
                Ok(code) => (code, None),
                Err(e) => (None, Some(e)),
            };
            {
                let mut s = me.state.lock().unwrap();
                s.running.remove(&id);
                me.count.send_replace(s.running.len());
            }
            me.exit(id, code, error);
        });
    }

    /// Writes to the stdin of the run `id` (one asked with `stdin`), and closes it with `end`.
    pub fn input(&self, id: i64, data: Option<String>, end: bool) {
        let mut s = self.state.lock().unwrap();
        let Some(r) = s.running.get_mut(&id) else { return };
        if let (Some(data), Some(tx)) = (data, &r.input) {
            let _ = tx.send(Input::Data(data));
        }
        if end && let Some(tx) = r.input.take() {
            let _ = tx.send(Input::End);
        }
    }

    /// Stops the run `id`.
    pub fn stop(&self, id: i64) {
        if let Some(r) = self.state.lock().unwrap().running.get(&id) {
            r.stop.send_replace(true);
        }
    }

    /// Stops every run, and waits until they have ended: the daemon part's process ended, or is being stopped. None
    /// starts after.
    pub async fn stop_all(&self) {
        {
            let mut s = self.state.lock().unwrap();
            s.closed = true;
            for r in s.running.values() {
                r.stop.send_replace(true);
            }
        }
        let mut count = self.count.subscribe();
        // A group that outlives SIGKILL (one that left it) is not waited for any longer.
        let _ = tokio::time::timeout(STOP * 3, count.wait_for(|n| *n == 0)).await;
    }

    /// How many run now.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        *self.count.borrow()
    }

    /// Runs `ask` to its end: its exit code (none when a signal ended it), or why it did not start.
    async fn run(
        &self,
        ask: RunAsk,
        mut input: mpsc::UnboundedReceiver<Input>,
        mut stopped: watch::Receiver<bool>,
    ) -> Result<Option<i32>, String> {
        let cwd = match &ask.cwd {
            Some(c) => {
                let c = PathBuf::from(c);
                if !c.is_absolute() || !tokio::fs::metadata(&c).await.is_ok_and(|m| m.is_dir()) {
                    return Err(BAD_CWD.into());
                }
                c
            }
            None => self.data_dir.clone(),
        };
        let spec = (self.of)(ask.session_id.clone()).await?;
        if *stopped.borrow() {
            return Err(STOPPED.into());
        }
        let mut cmd = tokio::process::Command::new(&spec.program);
        cmd.args(&ask.args)
            .current_dir(&cwd)
            .env_clear()
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(if ask.stdin { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = cmd.spawn().map_err(|e| not_started(&spec.program, &e))?;
        let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) else {
            return Err(not_started(&spec.program, &std::io::Error::other("no pid")));
        };
        log!(
            "plugin {}: runs {} for session {} ({})",
            self.plugin,
            display_name(&spec.program),
            ask.session_id,
            pid
        );
        let stdin = child.stdin.take();
        let writer = tokio::spawn(async move {
            let Some(mut stdin) = stdin else { return };
            while let Some(i) = input.recv().await {
                match i {
                    Input::Data(d) => {
                        if stdin.write_all(d.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Input::End => break,
                }
            }
            let _ = stdin.shutdown().await;
        });
        let readers = [
            self.read(ask.id, ToHostStream::Stdout, child.stdout.take()),
            self.read(ask.id, ToHostStream::Stderr, child.stderr.take()),
        ];
        let timeout = ask
            .timeout_ms
            .map_or(DEFAULT_TIMEOUT, |ms| Duration::from_millis(ms.max(0).unsigned_abs()))
            .clamp(MIN_TIMEOUT, MAX_TIMEOUT);
        let status = tokio::select! {
            s = child.wait() => s.ok(),
            _ = stopped.wait_for(|s| *s) => None,
            () = tokio::time::sleep(timeout) => None,
        };
        let status = match status {
            Some(s) => s,
            None => end_group(pid, &mut child).await,
        };
        writer.abort();
        // What it started may still hold its output open: the rest of its group is stopped too.
        let stop_reading = readers.each_ref().map(JoinHandle::abort_handle);
        let [out, err] = readers;
        let read_all = async {
            let _ = out.await;
            let _ = err.await;
        }
        .shared();
        let gone = async {
            read_all.clone().await;
            // Nor what holds none of it open.
            while group_alive(pid) {
                tokio::time::sleep(POLL).await;
            }
        };
        signal_group(pid, libc::SIGTERM);
        if tokio::time::timeout(STOP, gone).await.is_err() {
            signal_group(pid, libc::SIGKILL);
            if tokio::time::timeout(STOP, read_all.clone()).await.is_err() {
                log!(
                    "plugin {}: the output of {pid} is still open; not read any longer",
                    self.plugin
                );
                for reader in &stop_reading {
                    reader.abort();
                }
                // Waited for, as an aborted task may still be sending what it has read: no run.output after run.exit.
                read_all.await;
            }
        }
        Ok(status.code())
    }

    /// Passes on what `stream` writes, as text, until it closes.
    fn read<R: AsyncRead + Unpin + Send + 'static>(
        &self,
        id: i64,
        stream: ToHostStream,
        from: Option<R>,
    ) -> JoinHandle<()> {
        let send = self.send.clone();
        tokio::spawn(async move {
            let Some(mut from) = from else { return };
            let mut text = Utf8Text::default();
            let mut buf = vec![0u8; CHUNK];
            let pass = |data: String| {
                if !data.is_empty() {
                    send(ToHost::RunOutput {
                        data,
                        id: Int(id),
                        stream,
                    });
                }
            };
            loop {
                match from.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => pass(text.push(&buf[..n])),
                }
            }
            pass(text.finish());
        })
    }
}

/// Why a program did not start, for the person: without the environment it was given.
fn not_started(program: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        not_found(program)
    } else {
        format!("{} を起動できませんでした（{e}）。", display_name(program))
    }
}

/// Why a program that is not there did not start, as run.exit's error says it.
pub fn not_found(program: &str) -> String {
    let name = display_name(program);
    format!("{name} が見つかりません（gasho-daemon の PATH か GASHO_*_BIN）。")
}

/// The program's file name, as the log and the person are told it.
fn display_name(program: &str) -> String {
    Path::new(program)
        .file_name()
        .map_or_else(|| program.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Sends `sig` to the process group `pgid` (that of a process started with process_group(0)): gone already is fine.
pub fn signal_group(pgid: i32, sig: i32) {
    if pgid > 0 {
        // SAFETY: kill(2) with a negative pid only sends a signal to that process group, which is the one this
        // process started (its leader's pid); it touches no memory of ours.
        unsafe { libc::kill(-pgid, sig) };
    }
}

/// Whether something of the process group `pgid` is left.
pub fn group_alive(pgid: i32) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the group is there.
    pgid > 0 && unsafe { libc::kill(-pgid, 0) == 0 }
}

/// Ends the group of `child` (its leader `pgid`): SIGTERM, then SIGKILL after STOP; the leader's status.
async fn end_group(pgid: i32, child: &mut tokio::process::Child) -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    signal_group(pgid, libc::SIGTERM);
    if let Ok(Ok(s)) = tokio::time::timeout(STOP, child.wait()).await {
        return s;
    }
    signal_group(pgid, libc::SIGKILL);
    child
        .wait()
        .await
        .unwrap_or_else(|_| std::process::ExitStatus::from_raw(libc::SIGKILL))
}

/// Bytes read in pieces, as text: a character cut between two pieces waits for the rest of it, and bytes that are no
/// UTF-8 become U+FFFD.
#[derive(Default)]
struct Utf8Text {
    pending: Vec<u8>,
}

impl Utf8Text {
    fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(s) => {
                    out.push_str(s);
                    self.pending.clear();
                    return out;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.pending[..valid]).unwrap_or_default());
                    match e.error_len() {
                        Some(bad) => {
                            out.push(char::REPLACEMENT_CHARACTER);
                            self.pending.drain(..valid + bad);
                        }
                        // Cut at the end: the rest comes with the next piece.
                        None => {
                            self.pending.drain(..valid);
                            return out;
                        }
                    }
                }
            }
        }
    }

    /// What is left at the end.
    fn finish(self) -> String {
        String::from_utf8_lossy(&self.pending).into_owned()
    }
}

#[cfg(test)]
mod tests;
