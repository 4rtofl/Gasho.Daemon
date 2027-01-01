// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// One process running one version of a plugin's daemon part (HostProcess of plugins.ts). The TypeScript gasho-daemon
// forks its plugin-host, which imports daemon.js; this one runs daemon.js itself (`node daemon.js`), into which the
// plugin SDK (1.32 on) builds what plugin-host does (4rtofl/Gasho.Legacy#383). The two say ToHost and FromHost to each
// other, one message per line of JSON, over a Unix socket the process has at fd 3. The process ends its plugin's `stop`
// when the socket closes, so it also ends when gasho-daemon is gone.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gasho_os::ipc::{OwnedReadHalf, OwnedWriteHalf};
use gasho_protocol::{FromHost, Int, LocalWire, MachineWire, SessionWire, ToHost, ToHostCode};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use crate::github::{ExecCode, GitHubAsk, GitHubProxy};
use crate::log_local;
use crate::plugin_runs::{RunAsk, RunOf, Runs};
use crate::util::js_len;

/// How long a new process may take to load the plugin and run its `start`.
const READY: Duration = Duration::from_secs(10);
/// How long `stop` may take before SIGTERM, and SIGTERM before SIGKILL.
pub const STOP: Duration = Duration::from_secs(5);
/// How long an old version keeps answering the calls it took before it is stopped.
pub(crate) const DRAIN: Duration = Duration::from_secs(130);
/// The heap a daemon part's Node.js may use.
const MAX_OLD_SPACE: &str = "--max-old-space-size=512";

pub const NOT_RUNNING: &str = "このプラグインは、この working server では動いていません。";
const NO_ANSWER: &str = "working server から応答がありません。";
const STOPPED: &str = "プラグインの処理が途中で止まりました。";
const READ_ONLY: &str =
    "GitHub を変える操作（ctx.github.write）は、gasho-plugin.json の kind が write のメソッドの中でだけできます。";
const NO_NODE: &str =
    "Node.js（node）が見つかりません。gasho-daemon の PATH から node を起動できるようにしてください。";
/// A daemon.js of an SDK before 1.32 only exports the plugin: run by itself, it ends without a word.
pub const OLD_SDK: &str =
    "このプラグインの daemon.js は古い SDK でビルドされています。SDK 1.32 以降でビルドし直してください。";

/// How a call was answered. `user`: the message is for the person (a PluginError).
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// What the method returned: none for `undefined`.
    Ok(Option<Value>),
    Err {
        error: String,
        user: bool,
    },
}

impl Answer {
    fn user(error: &str) -> Self {
        Answer::Err {
            error: error.into(),
            user: true,
        }
    }
}

/// What a process tells the runner.
pub enum HostEvent {
    /// An event of the daemon part for the plugin's web parts (ctx.emit).
    Event { topic: String, data: Value, retain: bool },
    /// The process ended, with its exit code (none: by a signal).
    Exit(Option<i32>),
}

struct Pending {
    answer: oneshot::Sender<Answer>,
    write: bool,
}

#[derive(Default)]
struct State {
    calls: HashMap<i64, Pending>,
    next_id: i64,
    /// Whether the process said anything at all (an old daemon.js ends without a word).
    heard: bool,
    /// Set once it ended.
    exit: Option<Option<i32>>,
}

pub struct HostProcess {
    pub hash: String,
    pid: Option<u32>,
    out: mpsc::UnboundedSender<String>,
    state: Mutex<State>,
    ready: watch::Sender<Option<Result<(), String>>>,
    exited: watch::Sender<bool>,
    /// The agents it runs for sessions (ctx.session.run).
    runs: Arc<Runs>,
}

/// What a process starts with.
pub struct Init {
    pub machine: MachineWire,
    pub settings: Map<String, Value>,
    pub local: LocalWire,
}

/// `node` on the PATH gasho-daemon runs with (the service's).
pub fn find_node() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(gasho_os::fs::program_file("node")))
        .find(|f| gasho_os::fs::is_program(f))
}

fn signal(pid: Option<u32>, sig: i32) {
    if let Some(pid) = pid {
        gasho_os::process::signal(pid as i32, sig);
    }
}

/// Starts `cmd` with one end of a socket as its file descriptor 3: what comes out of the other, and what goes in.
#[cfg(unix)]
fn spawn_with_socket(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, OwnedReadHalf, OwnedWriteHalf)> {
    use std::os::fd::AsRawFd;
    let (parent, child_end) = std::os::unix::net::UnixStream::pair()?;
    let child_fd = child_end.as_raw_fd();
    // SAFETY: only dup2 and fcntl, which are async-signal-safe, run between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if child_fd == 3 {
                // Already there: only the close-on-exec flag goes.
                let flags = libc::fcntl(3, libc::F_GETFD);
                if flags < 0 || libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            } else if libc::dup2(child_fd, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    // The process has its own; ours would keep the socket open after it ended.
    drop(child_end);
    parent.set_nonblocking(true)?;
    let (reader, writer) = tokio::net::UnixStream::from_std(parent)?.into_split();
    Ok((child, reader, writer))
}

/// Windows has no file descriptors to hand a program but its own three: not done yet (docs/windows.md).
#[cfg(windows)]
fn spawn_with_socket(
    _: &mut tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, OwnedReadHalf, OwnedWriteHalf)> {
    Err(std::io::Error::other("this kind of plugin does not run on Windows yet"))
}

/// Logs each line a process writes, with the plugin's name before it.
fn log_lines<R: tokio::io::AsyncRead + Unpin + Send + 'static>(stream: Option<R>, prefix: String) {
    let Some(stream) = stream else { return };
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match lines.read_until(b'\n', &mut buf).await {
                Ok(0) | Err(_) => break,
                // A line that has not ended when the stream does is not logged (as plugins.ts).
                Ok(_) if buf.last() != Some(&b'\n') => break,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    let line = line.trim_end_matches('\n');
                    if !line.trim().is_empty() {
                        log_local!("{prefix}{line}");
                    }
                }
            }
        }
    });
}

impl HostProcess {
    /// Starts `node daemon.js` for plugin `id` and tells it `init`. Its events and its end go to `events`. Fails when
    /// no process could be started (no Node.js).
    pub fn start(
        id: &str,
        hash: &str,
        code_file: &Path,
        init: Init,
        github: Arc<GitHubProxy>,
        run_of: RunOf,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Result<Arc<HostProcess>, String> {
        let node = find_node().ok_or_else(|| NO_NODE.to_string())?;
        let mut cmd = tokio::process::Command::new(&node);
        cmd.arg(MAX_OLD_SPACE)
            .arg(code_file)
            .env("GASHO_PLUGIN", id)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (mut child, mut reader, mut writer) =
            spawn_with_socket(&mut cmd).map_err(|e| format!("{}: {e}", node.display()))?;
        let prefix = format!("plugin {id}: ");
        log_lines(child.stdout.take(), prefix.clone());
        log_lines(child.stderr.take(), prefix.clone());

        let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
        let runs = {
            let out = out.clone();
            Runs::new(
                id,
                run_of,
                PathBuf::from(&init.local.data_dir),
                Arc::new(move |m: ToHost| {
                    let _ = out.send(format!("{}\n", serde_json::to_value(&m).unwrap_or(Value::Null)));
                }),
            )
        };
        let proc = Arc::new(HostProcess {
            hash: hash.into(),
            pid: child.id(),
            out,
            state: Mutex::new(State {
                next_id: 1,
                ..State::default()
            }),
            ready: watch::Sender::new(None),
            exited: watch::Sender::new(false),
            runs,
        });

        // Writes what is sent, in order.
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        // Reads its messages: one per line, ended by "\n" only.
        {
            let p = proc.clone();
            let events = events.clone();
            tokio::spawn(async move {
                let mut head: Vec<u8> = Vec::new();
                let mut chunk = vec![0u8; 64 * 1024];
                loop {
                    let n = match reader.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut from = 0;
                    while let Some(i) = chunk[from..n].iter().position(|b| *b == b'\n') {
                        head.extend_from_slice(&chunk[from..from + i]);
                        p.receive(&head, &github, &events);
                        head.clear();
                        from += i + 1;
                    }
                    head.extend_from_slice(&chunk[from..n]);
                }
            });
        }
        // Its end.
        {
            let p = proc.clone();
            tokio::spawn(async move {
                let code = child.wait().await.ok().and_then(|s| s.code());
                let (calls, heard) = {
                    let mut s = p.state.lock().unwrap();
                    s.exit = Some(code);
                    (std::mem::take(&mut s.calls), s.heard)
                };
                for (_, c) in calls {
                    let _ = c.answer.send(Answer::user(STOPPED));
                }
                let why = if code == Some(0) && !heard {
                    OLD_SDK.to_string()
                } else {
                    format!(
                        "起動できませんでした（終了コード {}）。",
                        code.map_or("null".into(), |c| c.to_string())
                    )
                };
                p.settle(Err(why));
                p.exited.send_replace(true);
                let _ = events.send(HostEvent::Exit(code));
                // Nobody is left to stop the agents it ran.
                p.runs.stop_all().await;
            });
        }
        {
            let p = proc.clone();
            tokio::spawn(async move {
                tokio::time::sleep(READY).await;
                p.settle(Err(format!("{}秒たっても動き始めませんでした。", READY.as_secs())));
            });
        }
        proc.send(&ToHost::Init {
            plugin: id.into(),
            machine: init.machine,
            settings: init.settings,
            local: init.local,
        });
        Ok(proc)
    }

    /// Whether it started, once that is known (the first of: ready, failed, ended, timed out).
    fn settle(&self, r: Result<(), String>) {
        self.ready.send_if_modified(|v| {
            if v.is_some() {
                return false;
            }
            *v = Some(r);
            true
        });
    }

    /// Waits until the plugin is loaded and its `start` has run; why not, when it failed.
    pub async fn ready(&self) -> Result<(), String> {
        let mut rx = self.ready.subscribe();
        let r = rx.wait_for(Option::is_some).await;
        match r {
            Ok(v) => v.clone().unwrap_or(Ok(())),
            Err(_) => Err(STOPPED.into()),
        }
    }

    pub fn alive(&self) -> bool {
        self.state.lock().unwrap().exit.is_none()
    }

    /// The calls it is answering.
    pub fn busy(&self) -> usize {
        self.state.lock().unwrap().calls.len()
    }

    fn send(&self, m: &ToHost) {
        self.send_value(serde_json::to_value(m).unwrap_or(Value::Null));
    }

    fn send_value(&self, v: Value) {
        if !self.alive() {
            return;
        }
        let _ = self.out.send(format!("{v}\n"));
    }

    pub fn settings(&self, settings: Map<String, Value>) {
        self.send(&ToHost::Settings { settings });
    }

    pub fn folders(&self, folders: Vec<String>) {
        self.send(&ToHost::Folders { folders });
    }

    /// One line from the process.
    fn receive(self: &Arc<Self>, line: &[u8], github: &Arc<GitHubProxy>, events: &mpsc::UnboundedSender<HostEvent>) {
        self.state.lock().unwrap().heard = true;
        let Some(m) = from_host(line) else {
            return;
        };
        match m {
            FromHost::Ready => self.settle(Ok(())),
            FromHost::Failed { error } => self.settle(Err(error)),
            FromHost::Result {
                data,
                error,
                id,
                ok,
                user,
            } => {
                let Some(c) = self.state.lock().unwrap().calls.remove(&id.0) else {
                    return;
                };
                let answer = if ok {
                    // `null` stays apart from `undefined` (none).
                    Answer::Ok(data)
                } else {
                    Answer::Err {
                        error: error.unwrap_or_default(),
                        user: user == Some(true),
                    }
                };
                let _ = c.answer.send(answer);
            }
            FromHost::Github {
                args,
                call,
                id,
                max_age_seconds,
                max_buffer,
                repo,
                timeout_ms,
                write,
            } => {
                let ask = GitHubAsk {
                    args,
                    repo,
                    max_age_seconds: max_age_seconds.map(|v| v.0),
                    timeout_ms: timeout_ms.map(|v| v.0),
                    max_buffer: max_buffer.map(|v| v.0),
                };
                let p = self.clone();
                let github = github.clone();
                tokio::spawn(async move {
                    let r = p.gh(ask, call, write, &github).await;
                    p.send(&with_id(r, id));
                });
            }
            FromHost::Event { topic, data, retain } => {
                if !topic.is_empty() && js_len(&topic) <= 100 {
                    let _ = events.send(HostEvent::Event { topic, data, retain });
                }
            }
            FromHost::Run {
                args,
                cwd,
                id,
                session_id,
                stdin,
                timeout_ms,
            } => self.runs.start(RunAsk {
                id: id.0,
                session_id,
                args,
                cwd,
                stdin,
                timeout_ms: timeout_ms.map(|t| t.0),
            }),
            FromHost::RunInput { data, end, id } => self.runs.input(id.0, data, end == Some(true)),
            FromHost::RunStop { id } => self.runs.stop(id.0),
            FromHost::Unrecognized => {}
        }
    }

    /// Runs what the daemon part asked gh for; a write only in a call of a write method, so that the operations log
    /// has it.
    async fn gh(&self, ask: GitHubAsk, call: Option<Int>, write: bool, github: &GitHubProxy) -> ToHost {
        let allowed = call.is_some_and(|c| self.state.lock().unwrap().calls.get(&c.0).is_some_and(|p| p.write));
        if write && !allowed {
            return github_result(Err((READ_ONLY.into(), None, None, String::new(), String::new(), true)));
        }
        let r = if write {
            github.write(ask).await
        } else {
            github.read(ask).await
        };
        github_result(match r {
            Ok(o) => Ok((o.stdout, o.stderr)),
            Err(e) => Err((e.message, e.code, e.killed, e.stdout, e.stderr, false)),
        })
    }

    /// Calls `method` (or the daemon part's onSessionStop, `hook`), answered within `timeout`; past it, the call is
    /// aborted.
    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        method: &str,
        params: Option<Value>,
        session: Option<SessionWire>,
        settings: Map<String, Value>,
        timeout: Duration,
        write: bool,
        hook: bool,
    ) -> Answer {
        let (tx, mut rx) = oneshot::channel();
        let id = {
            let mut s = self.state.lock().unwrap();
            if s.exit.is_some() {
                return Answer::user(NOT_RUNNING);
            }
            let id = s.next_id;
            s.next_id += 1;
            s.calls.insert(id, Pending { answer: tx, write });
            id
        };
        let m = ToHost::Call {
            hook: hook.then(|| "sessionStop".to_string()),
            id: Int(id),
            method: method.into(),
            params: params.clone().unwrap_or(Value::Null),
            session,
            settings,
        };
        let mut v = serde_json::to_value(&m).unwrap_or(Value::Null);
        // No params is `undefined` to the method, not `null`.
        if params.is_none()
            && let Some(o) = v.as_object_mut()
        {
            o.remove("params");
        }
        self.send_value(v);
        match tokio::time::timeout(timeout, &mut rx).await {
            Ok(Ok(a)) => a,
            Ok(Err(_)) => Answer::user(STOPPED),
            Err(_) => {
                if self.state.lock().unwrap().calls.remove(&id).is_none() {
                    return rx.try_recv().unwrap_or(Answer::user(STOPPED));
                }
                self.send(&ToHost::Abort { id: Int(id) });
                Answer::user(NO_ANSWER)
            }
        }
    }

    async fn exited_within(&self, d: Duration) -> bool {
        let mut rx = self.exited.subscribe();
        tokio::time::timeout(d, rx.wait_for(|e| *e)).await.is_ok()
    }

    /// Ends the process: `stop` first, then SIGTERM, then SIGKILL; and the agents it ran for sessions.
    pub async fn stop(&self) {
        self.end().await;
        self.runs.stop_all().await;
    }

    async fn end(&self) {
        if !self.alive() {
            return;
        }
        self.send(&ToHost::Stop);
        if self.exited_within(STOP).await {
            return;
        }
        signal(self.pid, gasho_os::process::SIGTERM);
        if self.exited_within(STOP).await {
            return;
        }
        signal(self.pid, gasho_os::process::SIGKILL);
        self.exited_within(STOP).await;
    }

    /// Ends the process once the calls it took are answered (or after DRAIN).
    pub async fn retire(&self) {
        let until = Instant::now() + DRAIN;
        while self.busy() > 0 && Instant::now() < until && self.alive() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.stop().await;
    }
}

type GhFailure = (String, Option<ExecCode>, Option<bool>, String, String, bool);

/// gh's answer, as a github.result without its id.
fn github_result(r: Result<(String, String), GhFailure>) -> ToHost {
    match r {
        Ok((stdout, stderr)) => ToHost::GithubResult {
            code: None,
            error: None,
            id: Int(0),
            killed: None,
            ok: true,
            stderr,
            stdout,
            user: None,
        },
        Err((error, code, killed, stdout, stderr, user)) => ToHost::GithubResult {
            code: code.map(|c| match c {
                ExecCode::Number(n) => ToHostCode::Variant0(Int(n)),
                ExecCode::Name(s) => ToHostCode::Variant1(s),
            }),
            error: Some(error),
            id: Int(0),
            killed,
            ok: false,
            stderr,
            stdout,
            user: user.then_some(true),
        },
    }
}

fn with_id(mut m: ToHost, call: Int) -> ToHost {
    if let ToHost::GithubResult { id, .. } = &mut m {
        *id = call;
    }
    m
}

/// The limits of a `github` ask: what a plugin gave ctx.github, unchecked (plugin-host does not check them).
const GITHUB_LIMITS: [&str; 3] = ["maxAgeSeconds", "timeoutMs", "maxBuffer"];

/// One message of the process. A limit of a `github` ask that the protocol's Int does not read is read as github.ts's
/// clamp takes it, rather than the ask dropped (its call would wait for an answer until aborted): a number past the
/// range of i64 as the nearest end of it (the limit's bound), anything else that is no number as not given.
pub(crate) fn from_host(line: &[u8]) -> Option<FromHost> {
    if let Ok(m) = serde_json::from_slice(line) {
        return Some(m);
    }
    let mut v: Value = serde_json::from_slice(line).ok()?;
    let o = v
        .as_object_mut()
        .filter(|o| o.get("t").and_then(Value::as_str) == Some("github"))?;
    for k in GITHUB_LIMITS {
        let Some(f) = o.get(k) else { continue };
        if f.is_null() || Int::from_json(f).is_some() {
            continue;
        }
        match f.as_f64() {
            // `as` saturates: 1e20 is i64::MAX.
            Some(n) => o.insert(k.into(), Value::from(n as i64)),
            None => o.remove(k),
        };
    }
    serde_json::from_value(v).ok()
}

/// What the tests of the daemon parts share: the probe plugin built with the SDK (tests/fixtures/probe).
#[cfg(test)]
pub(crate) mod testing {
    use std::path::{Path, PathBuf};

    pub fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/probe")
            .join(name)
    }

    /// The probe's `onSessionStop`, and its `stop`, as daemon-sdk-1.32.0.mjs has them (see sdk_with).
    pub const ON_SESSION_STOP: &str = "\tasync onSessionStop(ctx) {\n\t\treturn {\n\t\t\ttitle: `done ${ctx.session.sessionId}`,\n\t\t\tbody: ctx.session.cwd\n\t\t};\n\t},\n";
    #[cfg(unix)]
    pub const STOP_HOOK: &str =
        "\tasync stop() {\n\t\tfs.writeFileSync(path.join(dataDir$1, \"stopped\"), String(process.pid));\n\t},\n";

    /// The probe built with SDK 1.32.0, with the part `from` of its definition replaced by `to`: a daemon part that does
    /// something else there, without building another one.
    pub fn sdk_with(from: &str, to: &str) -> String {
        let code = std::fs::read_to_string(fixture("daemon-sdk-1.32.0.mjs")).unwrap();
        assert_eq!(code.matches(from).count(), 1, "{from}");
        code.replace(from, to)
    }

    /// Whether Node.js is there to run the daemon parts; the tests that need it pass without it. Windows runs none yet
    /// (spawn_with_socket).
    pub fn have_node() -> bool {
        if cfg!(windows) {
            return false;
        }
        let there = super::find_node().is_some();
        if !there {
            eprintln!("no node on PATH: the daemon part is not run");
        }
        there
    }

    /// A gh that prints its arguments, and fails (4) when the first is "fail".
    pub fn fake_gh(dir: &Path) -> String {
        let gh = dir.join("gh");
        crate::util::write_program(
            &gh,
            "#!/bin/sh\nif [ \"$1\" = fail ]; then echo bad >&2; exit 4; fi\nprintf '%s ' \"$@\"\n",
        );
        gh.to_string_lossy().into_owned()
    }

    /// What runs no session's agent: every session is "not found".
    pub fn no_runs() -> crate::plugin_runs::RunOf {
        std::sync::Arc::new(|_| Box::pin(async { Err("このセッションは見つかりません。".to_string()) }))
    }

    /// Waits until `f` is true, for at most 10 s.
    pub async fn until(mut f: impl FnMut() -> bool) {
        for _ in 0..200 {
            if f() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("did not happen within 10 s");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::testing::*;
    use super::*;
    use serde_json::json;
    use std::os::fd::AsRawFd;

    fn settings(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn start(file: &str, dir: &Path, s: Value) -> (Arc<HostProcess>, mpsc::UnboundedReceiver<HostEvent>) {
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let init = Init {
            machine: MachineWire {
                id: "m".into(),
                name: "host".into(),
            },
            settings: settings(s),
            local: LocalWire {
                folders: vec!["/f".into()],
                data_dir: data.to_string_lossy().into_owned(),
            },
        };
        let github = Arc::new(GitHubProxy::new(fake_gh(dir)));
        let p = HostProcess::start("probe", "0123456789abcdef", &fixture(file), init, github, no_runs(), tx).unwrap();
        (p, rx)
    }

    async fn call(p: &HostProcess, method: &str, params: Option<Value>, write: bool) -> Answer {
        p.call(method, params, None, Map::new(), Duration::from_secs(10), write, false)
            .await
    }

    fn ok(a: Answer) -> Value {
        match a {
            Answer::Ok(Some(v)) => v,
            other => panic!("not a value: {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_daemon_js_of_sdk_1_32_answers_over_fd_3() {
        if !have_node() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (p, mut events) = start("daemon-sdk-1.32.0.mjs", dir.path(), json!({"a": 1}));
        p.ready().await.unwrap();
        // What `start` emitted, with what it was started with.
        let Some(HostEvent::Event { topic, data, retain }) = events.recv().await else {
            panic!("no event")
        };
        assert_eq!((topic.as_str(), retain), ("started", false));
        assert_eq!(
            data,
            json!({"settings": {"a": 1}, "folders": ["/f"], "machine": {"id": "m", "name": "host"}})
        );

        // No params is undefined to the method; null stays null, and undefined comes back as none.
        let v = ok(call(&p, "echo", None, false).await);
        assert_eq!(
            (v["params"].clone(), v["plugin"].clone()),
            (json!("undefined"), json!("probe"))
        );
        assert_eq!(
            ok(call(&p, "echo", Some(Value::Null), false).await)["params"],
            Value::Null
        );
        assert_eq!(call(&p, "nothing", None, false).await, Answer::Ok(None));
        assert_eq!(call(&p, "nul", None, false).await, Answer::Ok(Some(Value::Null)));
        let session = SessionWire {
            agent: None,
            cwd: "/w".into(),
            git_branch: None,
            github: None,
            managed: true,
            name: None,
            repos: Vec::new(),
            run: None,
            session_id: "s1".into(),
        };
        let v = p
            .call(
                "echo",
                None,
                Some(session),
                settings(json!({"b": 2})),
                Duration::from_secs(10),
                false,
                false,
            )
            .await;
        let v = ok(v);
        assert_eq!(
            (v["session"]["sessionId"].clone(), v["settings"].clone()),
            (json!("s1"), json!({"b": 2}))
        );
        p.folders(vec!["/g".into()]);
        assert_eq!(ok(call(&p, "echo", None, false).await)["folders"], json!(["/g"]));

        assert_eq!(
            call(&p, "fail", None, false).await,
            Answer::Err {
                error: "not like this".into(),
                user: true
            }
        );
        assert_eq!(
            call(&p, "crash", None, false).await,
            Answer::Err {
                error: "boom".into(),
                user: false
            }
        );
        assert_eq!(
            call(&p, "missing", None, false).await,
            Answer::Err {
                error: "probe に missing という処理はありません。".into(),
                user: true
            }
        );

        // Past its time, a call is aborted.
        let a = p
            .call("wait", None, None, Map::new(), Duration::from_millis(300), false, false)
            .await;
        assert_eq!(a, Answer::user(NO_ANSWER));
        let aborted = dir.path().join("data/aborted");
        until(|| aborted.exists()).await;
        assert_eq!(p.busy(), 0);

        // gh, run here.
        let v = ok(call(&p, "gh", Some(json!({"args": ["pr", "list"]})), false).await);
        assert_eq!(v, json!({"ok": {"stdout": "pr list ", "stderr": ""}}));
        let v = ok(call(&p, "gh", Some(json!({"args": ["fail"]})), false).await);
        assert_eq!((v["code"].clone(), v["killed"].clone()), (json!(4), json!(false)));
        assert!(
            v["error"].as_str().unwrap().ends_with(" fail (exit code 4)\nbad\n"),
            "{v}"
        );
        assert_eq!(
            ok(call(&p, "ghWrite", Some(json!({"args": ["pr", "merge"]})), true).await),
            json!("pr merge ")
        );
        assert_eq!(ok(call(&p, "ghWriteInRead", None, false).await), json!(READ_ONLY));

        // ctx.emit.
        assert_eq!(
            ok(call(
                &p,
                "emit",
                Some(json!({"topic": "t", "data": {"n": 1}, "retain": true})),
                false
            )
            .await),
            json!(true)
        );
        let Some(HostEvent::Event { topic, data, retain }) = events.recv().await else {
            panic!("no event")
        };
        assert_eq!((topic.as_str(), data, retain), ("t", json!({"n": 1}), true));

        // `stop` runs, and the process ends.
        let started = Instant::now();
        p.stop().await;
        assert!(!p.alive());
        assert!(started.elapsed() < STOP);
        assert!(dir.path().join("data/stopped").exists());
        assert_eq!(call(&p, "echo", None, false).await, Answer::user(NOT_RUNNING));
    }

    #[tokio::test]
    async fn a_daemon_js_of_an_older_sdk_is_a_failure_with_its_reason() {
        if !have_node() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (p, _events) = start("daemon-sdk-1.31.0.mjs", dir.path(), json!({}));
        assert_eq!(p.ready().await, Err(OLD_SDK.to_string()));
    }

    // 4rtofl/Gasho.Daemon#637: what a plugin says may be of a conversation.
    #[tokio::test]
    async fn what_a_plugin_prints_is_on_stdout_and_not_in_the_files_of_the_log() {
        log_lines(Some(&b"the person asked about Contoso\n"[..]), "plugin talker: ".into());
        let has = |l: &String| l == "plugin talker: the person asked about Contoso";
        for _ in 0..200 {
            if crate::util::LOGGED.lock().unwrap().iter().any(has) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(crate::util::LOGGED.lock().unwrap().iter().any(has));
        assert_eq!(crate::util::kept_with("the person asked about"), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_start_that_fails_tells_why() {
        if !have_node() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (p, _events) = start("daemon-sdk-1.32.0.mjs", dir.path(), json!({"failStart": true}));
        assert_eq!(p.ready().await, Err("start failed".to_string()));
    }

    #[tokio::test]
    async fn the_end_of_the_process_is_told() {
        if !have_node() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (p, mut events) = start("daemon-sdk-1.32.0.mjs", dir.path(), json!({}));
        p.ready().await.unwrap();
        let waiting = {
            let p = p.clone();
            tokio::spawn(async move { call(&p, "wait", None, false).await })
        };
        assert_eq!(ok(call(&p, "exit", None, false).await), json!("exiting"));
        loop {
            match events.recv().await {
                Some(HostEvent::Exit(code)) => {
                    assert_eq!(code, Some(3));
                    break;
                }
                Some(_) => continue,
                None => panic!("no end"),
            }
        }
        // The calls under way are answered.
        assert_eq!(waiting.await.unwrap(), Answer::user(STOPPED));
        assert!(!p.alive());
    }

    /// `code` run as gasho-daemon runs a daemon.js (node, with a Unix socket at fd 3), told to start with `dir` as its
    /// folder: the process, and gasho-daemon's end of the socket, once it is ready.
    fn run_daemon_js(code: &str, dir: &Path) -> (std::process::Child, std::os::unix::net::UnixStream) {
        use std::io::{BufRead, Write};
        use std::os::unix::process::CommandExt;
        let file = dir.join("daemon.mjs");
        std::fs::write(&file, code).unwrap();
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = theirs.as_raw_fd();
        let mut cmd = std::process::Command::new(find_node().unwrap());
        cmd.arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: only dup2 runs between fork and exec; it is async-signal-safe.
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        drop(theirs);
        let init = serde_json::json!({ "t": "init", "plugin": "hello", "machine": { "id": "m1", "name": "ubuntu" }, "settings": {}, "local": { "folders": [], "dataDir": dir } });
        (&ours).write_all(format!("{init}\n").as_bytes()).unwrap();
        let mut said = std::io::BufReader::new(ours.try_clone().unwrap());
        // What `start` emits comes first.
        loop {
            let mut line = String::new();
            assert!(said.read_line(&mut line).unwrap() > 0, "ended before it was ready");
            match serde_json::from_str::<Value>(&line).unwrap()["t"].as_str() {
                Some("ready") => break,
                Some("event") => continue,
                _ => panic!("not ready: {line}"),
            }
        }
        (child, ours)
    }

    /// The exit code of `child` once it has ended, within `within`.
    fn exit_code(child: &mut std::process::Child, within: Duration) -> Option<i32> {
        let until = Instant::now() + within;
        while Instant::now() < until {
            if let Some(s) = child.try_wait().unwrap() {
                return s.code();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        panic!("still running after {within:?}");
    }

    // plugins.test.ts:537. A call that is aborted (past its time) stops what it runs with ctx.exec: the SDK's exec, in
    // the daemon part, stops on the call's signal, which gasho-daemon's `abort` gives. gh of ctx.github, run here, is
    // not stopped by it, as github.ts does not stop it either (its answer is shared and kept).
    #[tokio::test]
    async fn an_aborted_call_stops_its_command() {
        if !have_node() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Past sleep's 60 s, so that only the abort can stop it.
        let code = sdk_with(
            "\t\twait: (_params, ctx) => new Promise((resolve) => {\n",
            r#"		wait: async (_params, ctx) => {
			const pid = path.join(dataDir$1, "pid");
			try {
				await ctx.exec("/bin/sh", ["-c", `sleep 60 & echo $! > "${pid}"; wait`], { timeoutMs: 120000 });
			} catch (e) {
				fs.writeFileSync(path.join(dataDir$1, "failed"), JSON.stringify({ killed: e.killed, message: e.message }));
			}
		},
		waitForAbort: (_params, ctx) => new Promise((resolve) => {
"#,
        );
        let file = dir.path().join("daemon.mjs");
        std::fs::write(&file, code).unwrap();
        let (p, _events) = start(file.to_str().unwrap(), dir.path(), json!({}));
        p.ready().await.unwrap();
        // Long enough for sh to write the pid on a busy machine.
        let a = p
            .call("wait", None, None, Map::new(), Duration::from_secs(2), false, false)
            .await;
        assert_eq!(a, Answer::user(NO_ANSWER));
        let failed = dir.path().join("data/failed");
        until(|| failed.exists()).await;
        let e: Value = serde_json::from_str(&std::fs::read_to_string(&failed).unwrap()).unwrap();
        assert_eq!(e["killed"], json!(true));
        assert!(
            e["message"]
                .as_str()
                .unwrap()
                .contains("(stopped (took too long or was aborted))"),
            "{e}"
        );
        let pid: i32 = std::fs::read_to_string(dir.path().join("data/pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: kill(2) with no signal only asks whether the process is there.
        until(|| unsafe { libc::kill(pid, 0) } != 0).await;
        p.stop().await;
    }

    // plugins.test.ts:431
    #[test]
    fn a_daemon_part_runs_its_stop_when_gasho_daemon_is_gone_or_sends_sigterm_and_ends_after_5_seconds_when_stop_does_not()
     {
        if !have_node() {
            return;
        }
        let code = std::fs::read_to_string(fixture("daemon-sdk-1.32.0.mjs")).unwrap();
        // gasho-daemon ended without a word (it crashed, or was killed): the socket and the pipes close.
        let dir = tempfile::tempdir().unwrap();
        let (mut gone, socket) = run_daemon_js(&code, dir.path());
        drop((gone.stdout.take(), gone.stderr.take(), socket));
        assert_eq!(exit_code(&mut gone, Duration::from_secs(15)), Some(0));
        assert!(dir.path().join("stopped").exists());

        // systemd stops a service by sending SIGTERM to all of its processes at once.
        let dir = tempfile::tempdir().unwrap();
        let (mut term, _socket) = run_daemon_js(&code, dir.path());
        // SAFETY: kill(2) of our child; it only sends a signal.
        unsafe { libc::kill(term.id() as i32, libc::SIGTERM) };
        assert_eq!(exit_code(&mut term, Duration::from_secs(15)), Some(0));
        assert!(dir.path().join("stopped").exists());

        // A stop that never ends, and keeps the process busy: it would run on after gasho-daemon for good.
        let dir = tempfile::tempdir().unwrap();
        let stuck = sdk_with(
            STOP_HOOK,
            "\tstop: () => new Promise(() => setInterval(() => {}, 1000)),\n",
        );
        let (mut stuck, socket) = run_daemon_js(&stuck, dir.path());
        let at = Instant::now();
        drop(socket);
        assert_eq!(exit_code(&mut stuck, Duration::from_secs(15)), Some(0));
        assert!(at.elapsed() < Duration::from_secs(15));
        assert!(!dir.path().join("stopped").exists());
    }
}
