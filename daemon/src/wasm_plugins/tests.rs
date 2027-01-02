// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon parts of plugin API 2, run with the tests' component (wasm-host/probe, built for wasm32-wasip3 by CI and
// named by GASHO_WASM_PROBE). Without it the tests pass, saying so; in CI it is there (CI is set), and they fail
// without it.
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gasho_protocol::{
    CommandResult, DaemonPluginEntry, DaemonPluginStatusState, DaemonPluginWasm, DaemonToHub, PluginComponent,
    PluginPartKind,
};
use gasho_wasm_host::cache::{self, ComponentCache};
use gasho_wasm_host::core::{AppInfo, Session, ViewContext};
use gasho_wasm_host::watch::{COPIED_TOO_MUCH, MEMORY_EXCEEDED, TIMED_OUT};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc};

use super::imports::GIVEN_TOO_MUCH;
use super::redraws::GATHER;
use super::*;
use crate::wasm_plugins::testing::fake_gh;

mod asked_2;
mod github_2;
mod operations_2;
mod parts_2;
mod sessions_2;
mod traps_2;

/// The tests' component; none (and a note) where it was not built.
pub(crate) fn probe() -> Option<Vec<u8>> {
    built("GASHO_WASM_PROBE")
}

/// The same built against plugin API 2.0's WIT, as the plugins released for it are.
fn probe_2_0() -> Option<Vec<u8>> {
    built("GASHO_WASM_PROBE_2_0")
}

/// And against plugin API 2.1's: its views are of revision 1 of the parts, as 2.0's.
fn probe_2_1() -> Option<Vec<u8>> {
    built("GASHO_WASM_PROBE_2_1")
}

fn built(var: &str) -> Option<Vec<u8>> {
    match std::env::var(var) {
        Ok(p) => Some(std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))),
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI builds the probe: {var} is missing"
            );
            eprintln!(
                "no {var}: the component is not run (cargo build --release --target wasm32-wasip3 in wasm-host/probe)"
            );
            None
        }
    }
}

/// Moves tokio's clock on by `d` (in a test of one thread), and lets the tasks run whose time has come. The clock runs
/// again at once: left paused, it would run ahead of what the components do.
pub(crate) async fn time_passes(d: Duration) {
    tokio::time::pause();
    tokio::time::advance(d).await;
    tokio::time::resume();
    // The timers that are over are seen to when the runtime waits next, the earliest first: before this one.
    tokio::time::sleep(Duration::from_millis(10)).await;
}

struct FakeHost {
    folders: Vec<String>,
    /// What runs for "claude" (as GASHO_CLAUDE_BIN names it).
    claude: String,
    /// The questions put to a copy of a session, and those that were stopped.
    asked: Arc<Mutex<Vec<(String, AskOptions)>>>,
    stopped: Arc<AtomicUsize>,
    sessions: Mutex<Vec<Session>>,
    /// What was asked to be started, and to be removed when it is not used.
    launched: Mutex<Vec<LaunchOptions>>,
    removed: Mutex<Vec<RemoveUnused>>,
    /// The command.result of both and of the commands, and what the worktree is used by.
    answer: Mutex<Value>,
    /// They are answered once this has a permit, when it is set.
    held: Mutex<Option<Arc<Semaphore>>>,
    worktrees: Mutex<Vec<Worktree>>,
    in_use: Mutex<Option<String>>,
}

/// The messages of the session "s1".
fn said() -> Vec<Message> {
    let m = |n: u64| Message {
        id: Some(format!("m{n}")),
        role: if n.is_multiple_of(2) { "user" } else { "assistant" }.into(),
        text: format!("発言 {n}"),
        at: Some(1000 + n),
    };
    (0..60).map(m).collect()
}

impl PartHost for FakeHost {
    fn messages(&self, id: &str, _max: usize) -> BoxFuture<'static, Result<Vec<Message>, String>> {
        let said = if id == "s1" { Ok(said()) } else { Err(NO_SESSION.into()) };
        Box::pin(async { said })
    }
    fn can_ask_copy(&self, id: &str) -> Result<(), String> {
        if id == "s1" { Ok(()) } else { Err(NO_SESSION.into()) }
    }
    /// Answers "待つ" only once it is stopped.
    fn ask_copy(
        &self,
        _id: &str,
        prompt: String,
        options: AskOptions,
        mut stop: watch::Receiver<bool>,
    ) -> BoxFuture<'static, Result<String, PluginError>> {
        let stopped = self.stopped.clone();
        self.asked.lock().unwrap().push((prompt.clone(), options));
        Box::pin(async move {
            if prompt != "待つ" {
                return Ok(format!("答え：{prompt}"));
            }
            let _ = stop.wait_for(|s| *s).await;
            stopped.fetch_add(1, Ordering::SeqCst);
            Err(PluginError::User("止めました。".into()))
        })
    }
    fn sessions(&self) -> Vec<Session> {
        self.sessions.lock().unwrap().clone()
    }
    fn launch(&self, options: LaunchOptions) -> BoxFuture<'static, CommandResult> {
        self.launched.lock().unwrap().push(options);
        self.answered()
    }
    fn remove_unused(&self, options: RemoveUnused) -> BoxFuture<'static, Result<CommandResult, String>> {
        self.removed.lock().unwrap().push(options);
        let r = match self.in_use.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => Ok(serde_json::from_value(self.answer.lock().unwrap().clone()).unwrap()),
        };
        Box::pin(async { r })
    }
    fn activity(&self, _id: &str) -> crate::wasm_plugins::Activity {
        (None, None)
    }
    fn worktrees(&self) -> Vec<Worktree> {
        self.worktrees.lock().unwrap().clone()
    }
    fn folders(&self) -> Vec<String> {
        self.folders.clone()
    }
    fn program(&self, name: &str) -> String {
        if name == "claude" {
            self.claude.clone()
        } else {
            name.into()
        }
    }
    fn command(&self, _m: Value) -> BoxFuture<'static, CommandResult> {
        self.answered()
    }
}

impl FakeHost {
    fn answered(&self) -> BoxFuture<'static, CommandResult> {
        let r = serde_json::from_value(self.answer.lock().unwrap().clone()).unwrap();
        let held = self.held.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(held) = held {
                held.acquire().await.unwrap().forget();
            }
            r
        })
    }
}

/// A claude that says the folder it runs in, its arguments and its stdin.
fn fake_claude(dir: &std::path::Path) -> String {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("my-claude");
    crate::util::write_program(&claude, "#!/bin/sh\necho \"cwd=$(pwd -P) args=$* stdin=$(cat)\"\n");
    claude.to_string_lossy().into_owned()
}

struct H {
    plugins: Arc<WasmPlugins>,
    sent: mpsc::UnboundedReceiver<DaemonToHub>,
    fetched: Arc<AtomicUsize>,
    /// The component is got once this has a permit.
    gate: Arc<Semaphore>,
    /// So is `next`, and the bytes of any other SHA-256: they are the component's too, so that version fails.
    other_gate: Arc<Semaphore>,
    sha: String,
    host: Arc<FakeHost>,
    /// The SHA-256 of another version, which does the same.
    next: String,
    dir: tempfile::TempDir,
}

fn harness(bytes: Vec<u8>) -> H {
    let h = held_harness(bytes);
    h.gate.add_permits(1);
    h.other_gate.add_permits(1);
    h
}

/// A harness whose parts stay starting (their component is not got) until `gate` is given a permit.
fn held_harness(bytes: Vec<u8>) -> H {
    let dir = tempfile::tempdir().unwrap();
    let (tx, sent) = mpsc::unbounded_channel();
    let fetched = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Semaphore::new(0));
    let other_gate = Arc::new(Semaphore::new(0));
    let sha = cache::sha256_hex(&bytes);
    // With a custom section "x" more.
    let next_bytes = Arc::new([bytes.as_slice(), &[0, 2, 1, b'x']].concat());
    let next = cache::sha256_hex(&next_bytes);
    let bytes = Arc::new(bytes);
    let host = Arc::new(FakeHost {
        folders: vec![dir.path().join("folder").to_string_lossy().into_owned()],
        claude: fake_claude(dir.path()),
        asked: Arc::default(),
        stopped: Arc::default(),
        sessions: Mutex::new(vec![Session {
            id: "s1".into(),
            machine: "m1".into(),
            agent: "claude".into(),
            cwd: "/tmp".into(),
            managed: true,
            status: "idle".into(),
            ..Default::default()
        }]),
        launched: Mutex::default(),
        removed: Mutex::default(),
        answer: Mutex::new(json!({"ok": false, "error": "no"})),
        in_use: Mutex::default(),
        held: Mutex::default(),
        worktrees: Mutex::default(),
    });
    let github = Arc::new(GitHubProxy::new(fake_gh(dir.path())));
    let plugins = WasmPlugins::new(WasmOptions {
        cache_dir: dir.path().join("cache"),
        data_dir: dir.path().join("data"),
        machine: Machine {
            id: "m1".into(),
            name: "test".into(),
        },
        send: Arc::new(move |m| {
            let _ = tx.send(m);
        }),
        fetch: {
            let (fetched, gate, other_gate, ours) = (fetched.clone(), gate.clone(), other_gate.clone(), sha.clone());
            let next = next.clone();
            Arc::new(move |_id, sha| {
                fetched.fetch_add(1, Ordering::SeqCst);
                let gate = if sha == ours { &gate } else { &other_gate };
                let bytes = if sha == next { &next_bytes } else { &bytes };
                let (bytes, gate) = (bytes.clone(), gate.clone());
                Box::pin(async move {
                    let _open = gate.acquire().await.unwrap();
                    Ok(bytes.to_vec())
                })
            })
        },
        host: host.clone(),
        attachments: Attachments::new(github.clone()),
        assets: Assets::new(dir.path().join("images")),
        github,
        changed: Arc::new(|| {}),
    });
    H {
        plugins,
        sent,
        fetched,
        gate,
        other_gate,
        sha,
        host,
        next,
        dir,
    }
}

/// An entry of a plugin built for the plugin API `api`.
pub(crate) fn entry_for(api: &str, id: &str, sha: &str, permissions: &[&str]) -> DaemonPluginEntry {
    let mut e = entry(id, sha, permissions, &[]);
    e.wasm.as_mut().unwrap().api = api.into();
    e
}

fn entry(id: &str, sha: &str, permissions: &[&str], commands: &[&str]) -> DaemonPluginEntry {
    DaemonPluginEntry {
        hash: "0123456789abcdef".into(),
        id: id.into(),
        run: true,
        session_stop: Some(true),
        settings: Default::default(),
        shared: Default::default(),
        wasm: Some(DaemonPluginWasm {
            api: "2.0".into(),
            commands: Some(commands.iter().map(|c| c.to_string()).collect()),
            components: vec![PluginComponent {
                part: PluginPartKind::Daemon,
                sha256: sha.into(),
                size: 1_i64.into(),
            }],
            permissions: Some(
                permissions
                    .iter()
                    .map(|p| serde_json::from_value(json!(p)).unwrap())
                    .collect(),
            ),
        }),
    }
}

impl H {
    fn state(&self, id: &str) -> (DaemonPluginStatusState, Option<String>) {
        self.plugins
            .status()
            .into_iter()
            .find(|s| s.id == id)
            .map(|s| (s.state, s.error))
            .unwrap_or((DaemonPluginStatusState::Off, None))
    }

    /// Whether a version of `id` is being made ready.
    fn starting(&self, id: &str) -> bool {
        let inner = self.plugins.inner.lock().unwrap();
        inner.slots.get(id).is_some_and(|s| s.starting.is_some())
    }

    /// How many requests to `id` wait for it to be ready.
    fn waiting(&self, id: &str) -> usize {
        let inner = self.plugins.inner.lock().unwrap();
        inner.slots.get(id).map_or(0, |s| s.waiting.len())
    }

    /// A call of `method` of "probe", answered in a task of its own.
    fn calling(&self, method: &str, params: Value) -> tokio::task::JoinHandle<Result<Option<Value>, Fail>> {
        let (plugins, method) = (self.plugins.clone(), method.to_string());
        tokio::spawn(async move {
            plugins
                .request(
                    "r1",
                    "probe",
                    None,
                    method,
                    Some(params),
                    Duration::from_secs(120),
                    false,
                    "app",
                )
                .await
        })
    }

    /// The version of "probe" that answers.
    async fn version(&self) -> Value {
        self.call("probe", "info", json!({}), false).await.unwrap()["version"].clone()
    }

    /// Waits for `id` to run, in the version it was given last (compiling may take a while: in CI, many tests compile
    /// at once).
    async fn running(&self, id: &str) {
        for _ in 0..4800 {
            match self.state(id) {
                (DaemonPluginStatusState::Running, _) if !self.starting(id) => return,
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("{id} did not run: {:?}", self.state(id));
    }

    async fn call(&self, id: &str, method: &str, params: Value, write: bool) -> Result<Value, Fail> {
        self.plugins
            .request(
                "r1",
                id,
                None,
                method.into(),
                Some(params),
                Duration::from_secs(15),
                write,
                "app",
            )
            .await
            .map(|v| v.unwrap_or(Value::Null))
    }

    /// Starts `was` and, while it is starting, gives `now` in its place; then lets it run.
    async fn change_while_starting(&self, was: DaemonPluginEntry, now: DaemonPluginEntry) {
        let id = was.id.clone();
        self.plugins.update(vec![was]);
        // Its component is asked for once the entry it starts with has been taken.
        crate::wasm_plugins::testing::until(|| self.fetched.load(Ordering::SeqCst) == 1).await;
        self.plugins.update(vec![now]);
        self.gate.add_permits(1);
        self.running(&id).await;
    }

    /// What lifecycle.changed told the part of `entry` (the one it has now), in order, until now: a shared value set
    /// here is told after all of it.
    async fn told(&self, mut entry: DaemonPluginEntry) -> Vec<Value> {
        let id = entry.id.clone();
        entry.shared.insert("last".into(), json!(true));
        self.plugins.update(vec![entry]);
        for _ in 0..200 {
            let told = self.call(&id, "changed", json!({}), false).await.unwrap();
            let told = told.as_array().unwrap();
            if let Some(i) = told.iter().position(|t| t == &json!({"what": "shared", "key": "last"})) {
                return told[..i].to_vec();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{id} was not told of the last change");
    }

    /// An event of the view `instance` of "probe", answered in a task of its own.
    fn event(&self, instance: &str, action: &str) -> tokio::task::JoinHandle<Result<Vec<Value>, String>> {
        let (plugins, instance) = (self.plugins.clone(), instance.to_string());
        let event = json!({"action": action, "key": "k", "value": {"tag": "none"}});
        tokio::spawn(async move { plugins.event("r1", "probe", Some(instance), None, &event).await })
    }

    /// Waits until the method `method` of "probe" answers `want`.
    async fn answers(&self, method: &str, want: Value) {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.call("probe", method, json!({}), false).await.unwrap();
            if last == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{method} answers {last}, not {want}");
    }

    /// What process.run of `command` says in "probe": its stdout, or why it does not run.
    async fn run(&self, command: &str, args: &[&str]) -> String {
        let params = json!({"command": command, "args": args});
        let r = self.call("probe", "run", params, false).await.unwrap();
        let said = r.get("error").unwrap_or(&r["stdout"]);
        said.as_str().unwrap().to_string()
    }

    /// The write method "write-on-go" of "probe", which writes before it answers, given `time` to answer.
    async fn write_on_go(&self, time: Duration) -> Result<Option<Value>, Fail> {
        let ask = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r"});
        self.plugins
            .request("r1", "probe", None, "write-on-go".into(), Some(ask), time, true, "app")
            .await
    }

    /// The messages of ui-host sent until none has come for a while.
    async fn redraws(&mut self) -> Vec<Value> {
        let mut seen = Vec::new();
        while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(500), self.sent.recv()).await {
            seen.push(serde_json::to_value(m).unwrap());
        }
        seen
    }

    /// The view "ok", in an app of `kind` that draws the parts up to `revision`.
    fn view_in(&self, kind: &str, revision: u32) -> ViewContext {
        let mut view = self.view("ok");
        view.app.kind = kind.into();
        view.app.revision = revision;
        view
    }

    fn view(&self, id: &str) -> ViewContext {
        ViewContext {
            slot: "session-panel".into(),
            id: id.into(),
            app: AppInfo {
                kind: "web".into(),
                revision: 2,
                settings: "{}".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

// 完了の条件 1: a plugin with `wasm` is got, checked and run, and plugin.status says running.
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_with_a_component_is_got_checked_and_runs() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    assert_eq!(h.fetched.load(Ordering::SeqCst), 1);
    let info = h.call("probe", "info", json!({}), false).await.unwrap();
    assert_eq!(info["id"], "probe");
    assert_eq!(info["api"], gasho_wasm_host::API);
    assert_eq!(info["machine"], json!({"id": "m1", "name": "test"}));
    assert_eq!(
        info["dataDir"],
        json!(h.dir.path().join("data/probe").to_string_lossy())
    );
    let st = h.plugins.status().into_iter().find(|s| s.id == "probe").unwrap();
    assert_eq!(st.sha256.as_deref(), Some(h.sha.as_str()));
}

// 完了の条件 2: a component whose SHA-256 is not the one named is not run: failed, with why.
#[tokio::test(flavor = "multi_thread")]
async fn a_component_whose_sha256_does_not_match_is_not_run() {
    let h = harness(b"not the component".to_vec());
    let other = cache::sha256_hex(b"another");
    h.plugins.update(vec![entry("probe", &other, &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    assert_eq!(h.state("probe").1.as_deref(), Some(cache::SHA256_MISMATCH));
    assert!(
        !ComponentCache::new(h.dir.path().join("cache"))
            .wasm_path(&other)
            .exists()
    );
    let e = h.call("probe", "echo", json!({}), false).await.unwrap_err();
    assert_eq!(e.error, cache::SHA256_MISMATCH);
}

// 4rtofl/Gasho.Epic#1254: gasho-daemon knows the Gasho server by the URL of its WebSocket.
#[tokio::test(flavor = "multi_thread")]
async fn a_component_is_got_over_http_from_the_server_of_the_websocket() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_url = format!("ws://{}/ws/daemon", l.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut req = Vec::new();
        let mut buf = [0u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut buf).await.unwrap() {
                0 => break,
                n => req.extend_from_slice(&buf[..n]),
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\nconnection: close\r\n\r\ncomponent")
            .await
            .unwrap();
        String::from_utf8(req).unwrap()
    });
    let sha = cache::sha256_hex(b"component");
    let fetch = http_fetch(&hub_url, "m1".into(), "secret".into());
    let got = fetch("word-meaning".into(), sha.clone()).await.unwrap();
    assert_eq!(got, b"component");
    let req = server.await.unwrap();
    assert!(
        req.starts_with(&format!("GET /plugins/word-meaning/components/{sha} HTTP/1.1\r\n")),
        "{req}"
    );
    assert!(
        req.to_ascii_lowercase()
            .contains("\r\nauthorization: bearer m1.secret\r\n"),
        "{req}"
    );
}

// 完了の条件 4: a method is called as plugin.request is, with its caller, and answers; github.write is refused in a
// method of kind "read", and runs in one of kind "write".
#[tokio::test(flavor = "multi_thread")]
async fn methods_get_the_caller_and_github_writes_only_in_write_methods() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let r = h.call("probe", "echo", json!({"a": 1}), false).await.unwrap();
    assert_eq!(
        r,
        json!({"params": {"a": 1}, "caller": "app", "kind": "read", "session": null})
    );
    let args = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r"});
    let r = h.call("probe", "gh-write", args.clone(), false).await.unwrap();
    assert_eq!(r["error"], READ_ONLY);
    assert_eq!(r["forPerson"], true);
    let r = h.call("probe", "gh-write", args, true).await.unwrap();
    assert_eq!(r["stdout"], "issue pin 1 --repo o/r ");
    let r = h.call("probe", "fail", json!({}), false).await.unwrap_err();
    assert_eq!(r, Fail::user("probe: failed"));
}

// 4rtofl/Gasho.Daemon#457, 1: a task a write method leaves behind may not write once the method has answered.
#[tokio::test(flavor = "multi_thread")]
async fn github_write_is_refused_once_the_method_has_answered() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let ran = watched_gh(&h);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let ask = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r", "answer": true});
    h.call("probe", "write-on-go", ask.clone(), true).await.unwrap();
    h.answers("waiting", json!(1)).await;
    h.call("probe", "go", json!({}), false).await.unwrap();
    h.answers("late", json!([READ_ONLY])).await;
    assert_eq!(ran(), "");
    // A write method called after it may.
    let ask = json!({"args": ["issue", "pin", "2", "--repo", "o/r"], "repo": "o/r"});
    let r = h.call("probe", "gh-write", ask, true).await.unwrap();
    assert_eq!(r["error"], json!(null), "{r}");
    assert_eq!(ran(), "issue pin 2\n");
}

// 4rtofl/Gasho.Daemon#457, 2: nor may the method itself, once its time (timeoutSeconds) has passed without an answer.
#[tokio::test(flavor = "multi_thread")]
async fn github_write_is_refused_once_the_time_of_the_method_has_passed() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let ran = watched_gh(&h);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let e = h.write_on_go(Duration::from_secs(1)).await.unwrap_err();
    assert_eq!(e.error, TIMED_OUT);
    h.answers("waiting", json!(1)).await;
    h.call("probe", "go", json!({}), false).await.unwrap();
    h.answers("late", json!([READ_ONLY])).await;
    assert_eq!(ran(), "");
}

// 4rtofl/Gasho.Daemon#457, 3 and 4: a write asked for in time runs to its end, and is answered, also when the method's
// time passes meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_under_way_goes_on_when_the_time_of_the_method_passes() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let (started, end) = (h.dir.path().join("gh-started"), h.dir.path().join("gh-end"));
    crate::util::write_program(
        &h.dir.path().join("gh"),
        &format!(
            "#!/bin/sh\n: >'{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\necho pinned\n",
            started.display(),
            end.display()
        ),
    );
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.call("probe", "go", json!({}), false).await.unwrap();
    let e = h.write_on_go(Duration::from_secs(5)).await.unwrap_err();
    assert_eq!(e.error, TIMED_OUT);
    assert!(started.exists());
    assert_eq!(h.call("probe", "late", json!({}), false).await.unwrap(), json!([]));
    std::fs::write(&end, "").unwrap();
    h.answers("late", json!(["pinned\n"])).await;
}

// 完了の条件 5: no file outside data-dir, no environment, no network.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_has_only_its_data_dir_and_no_environment_or_network() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let outside = h.dir.path().join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let inside = h.dir.path().join("data/probe/note.txt");
    let r = h
        .call(
            "probe",
            "write",
            json!({"path": inside.to_string_lossy(), "text": "hi"}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r["text"], "hi");
    let r = h
        .call("probe", "read", json!({"path": outside.to_string_lossy()}), false)
        .await
        .unwrap();
    assert!(r["error"].is_string(), "{r}");
    let r = h
        .call("probe", "read", json!({"path": "/etc/passwd"}), false)
        .await
        .unwrap();
    assert!(r["error"].is_string(), "{r}");
    let escape = h.dir.path().join("data/probe/../../outside.txt");
    let r = h
        .call("probe", "read", json!({"path": escape.to_string_lossy()}), false)
        .await
        .unwrap();
    assert!(r["error"].is_string(), "{r}");
    let r = h.call("probe", "env", json!({}), false).await.unwrap();
    assert_eq!(r["vars"], json!([]));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let r = h.call("probe", "connect", json!({"addr": addr}), false).await.unwrap();
    assert!(r["error"].is_string(), "{r}");
    let r = h
        .call("probe", "lookup", json!({"host": "localhost"}), false)
        .await
        .unwrap();
    assert!(r["error"].is_string(), "{r}");
}

// 完了の条件 6: process runs only what wasm.commands names (names, looked for on PATH, or as gasho-daemon finds them:
// claude by GASHO_CLAUDE_BIN), in the data-dir unless told, and nothing without the permission "process".
#[tokio::test(flavor = "multi_thread")]
async fn process_runs_only_the_commands_named_with_the_permission() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![
        entry("probe", &h.sha, &["process"], &["echo", "claude", "/bin/cat"]),
        entry("bare", &h.sha, &[], &["echo"]),
    ]);
    h.running("probe").await;
    h.running("bare").await;
    let echo = json!({"command": "echo", "args": ["hi"]});
    let r = h.call("probe", "run", echo.clone(), false).await.unwrap();
    assert_eq!(r["stdout"], "hi\n");
    // claude is the one gasho-daemon runs, in the data-dir (which is there): what word-meaning does.
    let data_dir = std::fs::canonicalize(h.dir.path().join("data/probe")).unwrap();
    let r = h
        .call(
            "probe",
            "run",
            json!({"command": "claude", "args": ["-p", "x"], "stdin": "q"}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r["stdout"], format!("cwd={} args=-p x stdin=q\n", data_dir.display()));
    let r = h
        .call(
            "probe",
            "run",
            json!({"command": "cat", "args": ["/etc/passwd"]}),
            false,
        )
        .await
        .unwrap();
    assert!(r["error"].as_str().unwrap().starts_with(NOT_A_COMMAND), "{r}");
    assert_eq!(r["notFound"], true);
    // A path is no command's name, even when gasho-plugin.json gives it.
    let r = h
        .call(
            "probe",
            "run",
            json!({"command": "/bin/cat", "args": ["/etc/passwd"]}),
            false,
        )
        .await
        .unwrap();
    assert!(r["error"].as_str().unwrap().starts_with(NOT_A_COMMAND), "{r}");
    let r = h
        .call(
            "probe",
            "run",
            json!({"command": "echo", "args": [], "cwd": "/"}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(r["error"], BAD_CWD);
    let r = h.call("bare", "run", echo, false).await.unwrap();
    assert_eq!(r["error"], NO_PROCESS);
    let r = h
        .call("bare", "spawn", json!({"command": "echo"}), false)
        .await
        .unwrap();
    assert_eq!(r["error"], NO_PROCESS);
    let r = h
        .call(
            "probe",
            "spawn",
            json!({"command": "echo", "args": ["from", "spawn"]}),
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (r["stdout"].clone(), r["code"].clone()),
        (json!("from spawn\n"), json!(0))
    );
}

/// gh of `h`, which writes what it is run with to a file (and the text of `--body-file`); what it wrote so far.
fn watched_gh(h: &H) -> impl Fn() -> String {
    let ran = h.dir.path().join("gh-ran");
    crate::util::write_program(
        &h.dir.path().join("gh"),
        &format!(
            "#!/bin/sh\nran='{}'\necho \"$1 $2 $3\" >>\"$ran\"\nfor a; do case $a in --body-file=*) cat \"${{a#*=}}\"              >>\"$ran\";; esac; done\n",
            ran.display()
        ),
    );
    move || std::fs::read_to_string(&ran).unwrap_or_default()
}

// 4rtofl/Gasho.Epic#1338, 完了の条件 1〜5: what may not be asked of gh does not start it, and says why for the person;
// what may starts it. Which arguments: gh_args/tests.rs.
#[tokio::test(flavor = "multi_thread")]
async fn gh_is_not_started_with_arguments_that_are_not_allowed() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let ran = watched_gh(&h);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let mutation = "query=mutation { addStar(input: {}) { clientMutationId } }";
    for (method, args) in [
        ("gh-read", json!(["auth", "token"])),
        ("gh-read", json!(["pr", "list", "--repo", "o/r", "--web"])),
        ("gh-read", json!(["issue", "close", "1", "--repo", "o/r"])),
        ("gh-read", json!(["api", "repos/o/r/labels", "-f", "name=x"])),
        ("gh-read", json!(["api", "graphql", "-f", mutation])),
        ("gh-read", json!(["api", "https://example.com/x"])),
        ("gh-read", json!(["pr", "list", "--repo", "example.com/o/r"])),
        ("gh-read", json!(["api", "repos/o/r/hooks"])),
        ("gh-write", json!(["repo", "delete", "o/r"])),
        ("gh-write", json!(["issue", "pin", "1", "--repo", "o/other"])),
        ("gh-write", json!(["api", "--method", "DELETE", "repos/o/r"])),
        ("gh-write", json!(["pr", "merge", "1", "--repo", "o/r", "--admin"])),
        (
            "gh-write",
            json!(["pr", "comment", "1", "--repo", "o/r", "--body-file=/etc/passwd"]),
        ),
    ] {
        let params = json!({"args": args, "repo": "o/r"});
        let r = h.call("probe", method, params, true).await.unwrap();
        let why = r["error"].as_str().unwrap_or_default();
        assert!(why.starts_with("このプラグインは、gh "), "{args}: {r}");
        assert_eq!(
            (&r["forPerson"], &r["exitCode"]),
            (&json!(true), &json!(null)),
            "{args}"
        );
    }
    assert_eq!(ran(), "");
    let ask = json!({"args": ["api", "graphql", "-f", "query={ viewer { login } }"]});
    let r = h.call("probe", "gh-read", ask, false).await.unwrap();
    assert_eq!(r["error"], json!(null), "{r}");
    assert_eq!(ran(), "api graphql -f\n");
}

// 4rtofl/Gasho.Epic#1338, 完了の条件 6: a text in a file of the data-dir reaches gh.
#[tokio::test(flavor = "multi_thread")]
async fn gh_reads_a_text_the_part_wrote_to_its_data_dir() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let ran = watched_gh(&h);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let file = h.dir.path().join("data/probe/body.md").to_string_lossy().into_owned();
    let params = json!({"path": file, "text": "本文"});
    assert_eq!(h.call("probe", "write", params, false).await.unwrap()["text"], "本文");
    let args = json!(["pr", "comment", "12", "--repo", "o/r", format!("--body-file={file}")]);
    let params = json!({"args": args, "repo": "o/r"});
    let r = h.call("probe", "gh-write", params, true).await.unwrap();
    assert_eq!(r["error"], json!(null), "{r}");
    assert_eq!(ran(), "pr comment 12\n本文");
}

// 4rtofl/Gasho.Daemon#457, 5: max-output is what the part gives, up to 64 MB.
#[tokio::test(flavor = "multi_thread")]
async fn process_keeps_no_more_than_64_mb_of_a_stream() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &["process"], &["head"])]);
    h.running("probe").await;
    const MB_64: usize = 64 << 20;
    for (max, len, over) in [
        (1000, 1000, None),
        (1000, 1001, Some(1000)),
        (100 << 20, MB_64, None),
        (100 << 20, MB_64 + 1, Some(MB_64)),
        (u32::MAX as usize, MB_64 + 1, Some(MB_64)),
    ] {
        let args = json!(["-c", len.to_string(), "/dev/zero"]);
        let params = json!({"command": "head", "args": args, "maxOutput": max, "lengths": true});
        let r = h.call("probe", "run", params, false).await.unwrap();
        let want = match over {
            None => json!({"stdout": len, "stderr": 0}),
            Some(most) => json!({"error": format!("head の出力が {most} バイトを超えました。"), "killed": true}),
        };
        assert_eq!(r, want, "{max} {len}");
    }
}

// 4rtofl/Gasho.Epic#1338, 完了の条件 7: a variable that is not on the list starts nothing; one that is reaches it.
#[tokio::test(flavor = "multi_thread")]
async fn process_gives_only_the_variables_of_the_list() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &["process"], &["sh"])]);
    h.running("probe").await;
    let made = h.dir.path().join("made");
    let ask = |script: &str, env: Value| json!({"command": "sh", "args": ["-c", script], "env": env});
    for name in ["PATH", "GIT_SSH_COMMAND", "PROBE"] {
        let params = ask(
            &format!("touch '{}'", made.display()),
            json!({"LANG": "C", name: "/tmp"}),
        );
        for method in ["run", "spawn"] {
            let r = h.call("probe", method, params.clone(), false).await.unwrap();
            assert!(r["error"].as_str().unwrap().ends_with(name), "{method} {name}: {r}");
            assert_eq!(r["forPerson"], true);
        }
    }
    assert!(!made.exists());
    let params = ask("echo $NO_COLOR $LC_ALL", json!({"NO_COLOR": "1", "LC_ALL": "C"}));
    for method in ["run", "spawn"] {
        let r = h.call("probe", method, params.clone(), false).await.unwrap();
        assert_eq!(r["stdout"], "1 C\n", "{method}: {r}");
    }
}

// 4rtofl/Gasho.Epic#1338, 完了の条件 8: a file of the data-dir named as a command is not what runs, and a command that is
// nowhere on PATH is not found. PATH's relative folders: run_rules.rs.
#[tokio::test(flavor = "multi_thread")]
async fn process_runs_the_program_on_path_and_not_one_of_the_data_dir() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let commands = ["echo", "gasho-no-such-command", "sh"];
    h.plugins.update(vec![entry("probe", &h.sha, &["process"], &commands)]);
    h.running("probe").await;
    let data = h.dir.path().join("data/probe");
    for name in &commands[..2] {
        crate::util::write_program(&data.join(name), "#!/bin/sh\nprintf 'of the data-dir'\n");
    }
    assert_eq!(h.run("echo", &["hi"]).await, "hi\n");
    // The programs it runs in turn look in the same folders.
    let path = run_rules::absolute_path(std::env::var_os("PATH").as_deref()).unwrap();
    assert_eq!(
        h.run("sh", &["-c", "echo \"$PATH\""]).await,
        format!("{}\n", path.to_string_lossy())
    );
    let params = json!({"command": commands[1], "args": []});
    for method in ["run", "spawn"] {
        let r = h.call("probe", method, params.clone(), false).await.unwrap();
        assert_eq!(r["notFound"], true, "{method}: {r}");
    }
}

// 4rtofl/Gasho.Epic#1338, 完了の条件 9・10: a folder is where its path leads. In the data-dir the command runs there;
// outside, by ".." or a symbolic link, nothing starts. What was allowed stays so: a folder Gasho offers, with what is
// in it, and a session's (/tmp, a symbolic link on macOS).
#[tokio::test(flavor = "multi_thread")]
async fn process_runs_in_the_folder_a_path_leads_to_when_it_is_allowed() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &["process"], &["pwd"])]);
    h.running("probe").await;
    let top = std::fs::canonicalize(h.dir.path()).unwrap();
    let data = top.join("data/probe");
    for d in ["data/probe/work", "folder/inner", "outside"] {
        std::fs::create_dir_all(top.join(d)).unwrap();
    }
    std::os::unix::fs::symlink(top.join("outside"), data.join("link")).unwrap();
    std::os::unix::fs::symlink(data.join("work"), data.join("to-work")).unwrap();
    // As the part writes them: from host.data-dir, which may itself go through a symbolic link.
    let given = h.dir.path().join("data/probe");
    let work = data.join("work");
    for (cwd, runs_in) in [
        (given.join("work"), &work),
        (given.join("work/../work"), &work),
        (given.join("to-work"), &work),
        (h.dir.path().join("folder/inner"), &top.join("folder/inner")),
        ("/tmp".into(), &std::fs::canonicalize("/tmp").unwrap()),
    ] {
        for method in ["run", "spawn"] {
            let params = json!({"command": "pwd", "args": ["-P"], "cwd": cwd});
            let r = h.call("probe", method, params, false).await.unwrap();
            assert_eq!(r["stdout"], format!("{}\n", runs_in.display()), "{method} {cwd:?}: {r}");
        }
    }
    for cwd in [
        given.join("../../outside"),
        given.join("link"),
        given.join("link/."),
        given.join("none"),
        given.join(".."),
        "work".into(),
    ] {
        for method in ["run", "spawn"] {
            let params = json!({"command": "pwd", "args": [], "cwd": cwd});
            let r = h.call("probe", method, params, false).await.unwrap();
            assert_eq!(r["error"], BAD_CWD, "{method} {cwd:?}: {r}");
        }
    }
}

// 完了の条件 7: a render that never ends, and a method, are stopped by the epoch with an error of time; gasho-daemon
// goes on, and the part is started again.
#[tokio::test(flavor = "multi_thread")]
async fn code_that_never_ends_is_stopped_with_an_error_and_the_daemon_goes_on() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins
        .update(vec![entry("probe", &h.sha, &[], &[]), entry("other", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.running("other").await;
    let e = h
        .plugins
        .render("probe", "v1".into(), h.view("spin"))
        .await
        .unwrap_err();
    assert_eq!(e, TIMED_OUT);
    assert_eq!(
        h.call("other", "echo", json!({}), false).await.unwrap()["caller"],
        "app"
    );
    h.running("probe").await;
    let r = h
        .plugins
        .request(
            "r1",
            "probe",
            None,
            "spin".into(),
            None,
            Duration::from_secs(2),
            false,
            "app",
        )
        .await
        .unwrap_err();
    assert_eq!(r.error, TIMED_OUT);
    // Stopped by the epoch once its call's time (at least 5 s) has passed, then started again.
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    assert_eq!(h.state("probe").1.as_deref(), Some(TIMED_OUT));
    h.running("probe").await;
    assert_eq!(
        h.call("probe", "echo", json!({}), false).await.unwrap()["caller"],
        "app"
    );
}

// 完了の条件 8: more than 512 MB fails that plugin only.
#[tokio::test(flavor = "multi_thread")]
async fn memory_past_512_mb_fails_only_that_plugin() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins
        .update(vec![entry("probe", &h.sha, &[], &[]), entry("other", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.running("other").await;
    let e = h.call("probe", "alloc", json!({"mb": 600}), false).await.unwrap_err();
    assert_eq!(e.error, MEMORY_EXCEEDED);
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    assert_eq!(h.state("probe").1.as_deref(), Some(MEMORY_EXCEEDED));
    assert_eq!(h.state("other").0, DaemonPluginStatusState::Running);
    assert_eq!(
        h.call("other", "alloc", json!({"mb": 64}), false).await.unwrap()["len"],
        64 << 20
    );
}

// 完了の条件 9: a tree that names a node not before it, holds one twice, or is too large is not sent: an error.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_tree_is_an_error_and_a_good_one_is_sent() {
    let Some(bytes) = probe_2_1() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    for (id, said) in [("ahead", "前でない"), ("twice", "2 か所"), ("many", "多すぎ")] {
        let e = h.plugins.render("probe", id.into(), h.view(id)).await.unwrap_err();
        assert!(e.contains(said), "{id}: {e}");
    }
    let t = h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap().tree;
    assert_eq!(
        t["nodes"][0]["part"],
        json!({"tag": "text", "val": {"text": "instance v1", "style": "normal", "tone": "neutral", "selectable": false}})
    );
    let screen = h
        .plugins
        .event(
            "r1",
            "probe",
            Some("v1".into()),
            None,
            &json!({"action": "toast", "key": "k", "value": {"tag": "none"}}),
        )
        .await
        .unwrap();
    assert_eq!(screen, vec![json!({"type": "toast", "message": "probe: k"})]);
    let t = h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap().tree;
    assert_eq!(t["nodes"][2]["part"]["val"]["text"], "clicks 1");
    h.plugins.close("probe", "v1".into());
    let e = h
        .plugins
        .event(
            "r1",
            "probe",
            Some("v1".into()),
            None,
            &json!({"action": "toast", "value": {"tag": "none"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e, NO_VIEW);
}

// 4rtofl/Gasho.Epic#1652: a view closed while its handler waits is dropped once the handler has ended; the part and its
// other views go on meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_closed_while_its_handler_waits_is_dropped_once_the_handler_ends() {
    for bytes in [probe_2_1(), probe()] {
        let Some(bytes) = bytes else { return };
        let h = harness(bytes);
        h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
        h.running("probe").await;
        for v in ["v1", "v2"] {
            h.plugins.render("probe", v.into(), h.view("ok")).await.unwrap();
        }
        let waiting = h.event("v1", "wait");
        h.answers("waiting", json!(1)).await;
        h.plugins.close("probe", "v1".into());
        // For the screen it is closed at once.
        assert_eq!(h.event("v1", "toast").await.unwrap(), Err(NO_VIEW.into()));
        assert_eq!(
            h.event("v2", "toast").await.unwrap(),
            Ok(vec![json!({"type": "toast", "message": "probe: k"})])
        );
        h.answers("dropped", json!([])).await;
        assert_eq!(h.state("probe"), (DaemonPluginStatusState::Running, None));

        h.call("probe", "go", json!({}), false).await.unwrap();
        assert_eq!(
            waiting.await.unwrap(),
            Ok(vec![json!({"type": "toast", "message": "waited: v1"})])
        );
        h.answers("dropped", json!(["v1"])).await;
        // With no call under way, it is dropped at once.
        h.plugins.close("probe", "v2".into());
        h.answers("dropped", json!(["v1", "v2"])).await;
    }
}

// 4rtofl/Gasho.Epic#1652: so is a view closed while it is drawn for the first time; one whose drawing had not begun is
// not made (4rtofl/Gasho.Daemon#475, 12).
#[tokio::test(flavor = "multi_thread")]
async fn a_view_closed_while_it_is_first_drawn_is_dropped() {
    for bytes in [probe_2_1(), probe()] {
        let Some(bytes) = bytes else { return };
        let h = harness(bytes);
        h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
        h.running("probe").await;
        let mut drawing = Box::pin(h.plugins.render("probe", "v1".into(), h.view("ok")));
        // Polled once, it has asked the part; the close comes right behind.
        assert!(futures_util::FutureExt::now_or_never(&mut drawing).is_none());
        h.plugins.close("probe", "v1".into());
        let made = match drawing.await {
            Ok(_) => json!(["v1"]),
            Err(e) => {
                assert_eq!(e, CLOSED);
                json!([])
            }
        };
        assert_eq!(h.event("v1", "toast").await.unwrap(), Err(NO_VIEW.into()));
        h.answers("dropped", made).await;
    }
}

// 完了の条件 10: the same SHA-256 is got and compiled once; started again, it is loaded from the cache.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_component_is_got_and_compiled_once() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("cached", &h.sha, &[], &[])]);
    h.running("cached").await;
    let mut off = entry("cached", &h.sha, &[], &[]);
    off.run = false;
    h.plugins.update(vec![off]);
    crate::wasm_plugins::testing::until(|| h.state("cached").0 == DaemonPluginStatusState::Off).await;
    // Not cleared: the other tests, which run at the same time, look for their lines in it.
    let before = crate::util::LOGGED.lock().unwrap().len();
    h.plugins.update(vec![entry("cached", &h.sha, &[], &[])]);
    h.running("cached").await;
    assert_eq!(h.fetched.load(Ordering::SeqCst), 1);
    let logged = crate::util::LOGGED.lock().unwrap()[before..].to_vec();
    assert!(
        !logged
            .iter()
            .any(|l| l.contains("plugin cached: compiled its component")),
        "{logged:?}"
    );
}

// 4rtofl/Gasho.Daemon#637: what a plugin says may be of a conversation.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_part_logs_is_on_stdout_and_not_in_the_files_of_the_log() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("says", &h.sha, &[], &[])]);
    h.running("says").await;
    let shown = crate::util::LOGGED.lock().unwrap().clone();
    assert!(
        shown.iter().any(|l| l == "plugin says (info): probe: init"),
        "{shown:?}"
    );
    let kept = crate::util::KEPT.lock().unwrap().clone();
    assert!(
        kept.iter()
            .any(|(_, _, l)| l.starts_with("plugin says: its component "))
    );
    assert!(!kept.iter().any(|(_, _, l)| l.contains("probe: init")));
}

// 完了の条件 11: ui-host.refresh tells the Gasho server (plugin.view.refresh), and invalidate the view.
#[tokio::test(flavor = "multi_thread")]
async fn ui_host_refresh_and_invalidate_are_sent_to_the_gasho_server() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.plugins.render("probe", "v9".into(), h.view("ok")).await.unwrap();
    h.call("probe", "refresh", json!({}), false).await.unwrap();
    h.call("probe", "invalidate", json!({"instance": "v9"}), false)
        .await
        .unwrap();
    let seen = h.redraws().await;
    assert!(
        seen.contains(&json!({"type": "plugin.view.refresh", "plugin": "probe"})),
        "{seen:?}"
    );
    assert!(
        seen.contains(&json!({"type": "plugin.view.invalidate", "plugin": "probe", "instance": "v9"})),
        "{seen:?}"
    );
}

// 4rtofl/Gasho.Daemon#456, 4: asked again and again, each view of the part is told of once at a time (redraws.rs), and a
// view the part does not have, never; what is asked after that is told again.
#[tokio::test(flavor = "multi_thread")]
async fn views_invalidated_again_and_again_are_told_of_once_each_at_a_time() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    for v in ["v1", "v2"] {
        h.plugins.render("probe", v.into(), h.view("ok")).await.unwrap();
    }
    let at = Instant::now();
    let params = json!({"instances": ["v1", "v2", "not-one"], "times": 200});
    h.call("probe", "redraw", params, false).await.unwrap();
    // As many times as the views were gathered: once, unless this machine is slow.
    let most = 1 + usize::try_from(at.elapsed().as_millis() / GATHER.as_millis()).unwrap();
    let seen = h.redraws().await;
    let told = |i: &str| seen.iter().filter(|m| m["instance"] == i).count();
    for v in ["v1", "v2"] {
        assert!((1..=most).contains(&told(v)), "{v}, {most}: {seen:?}");
    }
    assert_eq!(told("not-one"), 0);
    let refreshed = seen.iter().filter(|m| m["type"] == "plugin.view.refresh").count();
    assert!((1..=most).contains(&refreshed), "{most}: {seen:?}");

    h.call("probe", "invalidate", json!({"instance": "v2"}), false)
        .await
        .unwrap();
    let again = json!({"type": "plugin.view.invalidate", "plugin": "probe", "instance": "v2"});
    assert_eq!(h.redraws().await, [again]);

    // A view that was closed is the part's no more.
    h.plugins.close("probe", "v1".into());
    h.answers("dropped", json!(["v1"])).await;
    h.call("probe", "invalidate", json!({"instance": "v1"}), false)
        .await
        .unwrap();
    assert!(h.redraws().await.is_empty());
}

/// A plugin that has daemon.js alone.
fn daemon_js(id: &str) -> DaemonPluginEntry {
    DaemonPluginEntry {
        wasm: None,
        ..entry(id, "", &[], &[])
    }
}

/// The PluginRunner that answers the Gasho server with the parts of `h`, its messages written by hub_client.rs.
fn runner(h: &H) -> (Arc<crate::plugins::PluginRunner>, mpsc::UnboundedReceiver<String>) {
    let (hub, out) = crate::hub_client::connected();
    let runner = crate::plugins::PluginRunner::new(crate::plugins::PluginOptions {
        send: Arc::new(move |m| hub.send(m)),
        // "s1" was started from Gasho.
        session: Arc::new(|id| {
            let session = matches!(id.as_str(), "s1" | "not-gashos").then(|| Session {
                managed: id == "s1",
                cwd: "/w".into(),
                id,
                ..Default::default()
            });
            Box::pin(async move { session })
        }),
        enabled: true,
        wasm: h.plugins.clone(),
    });
    (runner, out)
}

// 4rtofl/Gasho.Daemon#456, 1: an answer the Gasho server would close the connection for goes as an error, and the part
// goes on. (That the connection stays: hub_client.rs.)
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_too_large_for_the_gasho_server_is_an_error() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let (runner, mut out) = runner(&h);
    runner.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let mut ask = async |mb: u64| {
        let params = Some(json!({"mb": mb}));
        runner
            .request(
                "r1".into(),
                "probe".into(),
                None,
                "big".into(),
                params,
                60_000,
                false,
                "app",
            )
            .await;
        loop {
            let m: Value = serde_json::from_str(&out.recv().await.unwrap()).unwrap();
            if m["type"] == "plugin.response" {
                return m;
            }
        }
    };
    assert_eq!(
        ask(17).await,
        json!({"type": "plugin.response", "requestId": "r1", "error": crate::hub_client::ANSWER_TOO_LARGE})
    );
    assert_eq!(ask(14).await["result"].as_str().map(str::len), Some(14 << 20));
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Running);
}

// 4rtofl/Gasho.Daemon#487, 1: a part whose init fails with an error larger than a message may be does not keep the state
// of the other plugins from the Gasho server.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_error_of_init_leaves_plugin_status_with_every_plugin() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let (runner, mut out) = runner(&h);
    let mut bad = entry("bad", &h.sha, &[], &[]);
    bad.settings.insert("initErrorMb".into(), json!(17));
    runner.update(vec![entry("probe", &h.sha, &[], &[]), bad]);
    h.running("probe").await;
    // It is started again and again: looked at until it has failed.
    let (failed, runs) = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            runner.status(true);
            while let Ok(text) = out.try_recv() {
                let m: Value = serde_json::from_str(&text).unwrap();
                let of = |id: &str| m["plugins"].as_array()?.iter().find(|p| p["id"] == id).cloned();
                if m["type"] == "plugin.status"
                    && let (Some(bad), Some(probe)) = (of("bad"), of("probe"))
                    && bad["state"] == "failed"
                {
                    return (bad, probe);
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("no plugin.status says that it failed");
    assert_eq!(failed["error"].as_str().unwrap(), "x".repeat(2000));
    assert_eq!(runs["state"], "running");
}

// 4rtofl/Gasho.Daemon#456, 3
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_value_of_more_than_64_kb_is_an_error_and_is_not_sent() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    // As JSON, with its quotes.
    let of = |bytes: usize| json!({"key": "k", "value": "x".repeat(bytes - 2)});
    let r = h.call("probe", "shared-set", of((64 << 10) + 1), false).await.unwrap();
    assert_eq!(r, json!({"user": "値が大きすぎます（64KB まで）。"}));
    let plugins = h.plugins.clone();
    let set = tokio::spawn(async move {
        plugins
            .request(
                "r1",
                "probe",
                None,
                "shared-set".into(),
                Some(of(64 << 10)),
                Duration::from_secs(15),
                false,
                "app",
            )
            .await
    });
    // The first one sent is of the value that is not too large.
    let Some(DaemonToHub::PluginSharedSet { request_id, value, .. }) = h.sent.recv().await else {
        panic!("not a plugin.shared.set");
    };
    assert_eq!(value.as_str().map(str::len), Some((64 << 10) - 2));
    h.plugins.shared_result(&request_id, None);
    assert_eq!(set.await.unwrap().unwrap(), Some(json!({})));
}

// 4rtofl/Gasho.Daemon#456, 6: what a part gives the host in one call has a limit: an error past it, and every part goes
// on; past the most the host copies at all, the part stops, with why, and the others go on.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_given_to_the_host_in_one_call_has_a_limit() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![
        entry("probe", &h.sha, &["process"], &["claude"]),
        entry("other", &h.sha, &[], &[]),
    ]);
    h.running("probe").await;
    h.running("other").await;
    let large = "x".repeat(5 << 20);
    for (method, params) in [
        ("gh-read", json!({"args": [large]})),
        ("run", json!({"command": "claude", "args": [], "stdin": large})),
        ("run", json!({"command": "claude", "args": [large]})),
        ("spawn", json!({"command": "claude", "args": [large]})),
        ("hub", json!({"method": "x", "params": {"a": large}})),
        ("shared-set", json!({"key": large, "value": 1})),
    ] {
        let r = h.call("probe", method, params, false).await.unwrap();
        let said = r.get("error").or(r.get("user"));
        assert_eq!(said, Some(&json!(GIVEN_TOO_MUCH)), "{method}");
    }
    let r = h
        .call("probe", "gh-write", json!({"args": [large], "repo": "o/r"}), true)
        .await;
    assert_eq!(r.unwrap()["error"], GIVEN_TOO_MUCH);
    assert!(h.sent.try_recv().is_err());
    // What the plugins give is let through: 1 MB to a command's stdin.
    let stdin = "x".repeat(1 << 20);
    let r = h
        .call("probe", "run", json!({"command": "claude", "stdin": stdin}), false)
        .await
        .unwrap();
    assert!(r["stdout"].as_str().unwrap().contains(&stdin), "{:?}", r["error"]);
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Running);

    let e = h.call("probe", "big", json!({"mb": 70}), false).await.unwrap_err();
    assert_eq!(e, Fail::user(COPIED_TOO_MUCH));
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    assert_eq!(h.state("probe").1.as_deref(), Some(COPIED_TOO_MUCH));
    assert_eq!(
        h.call("other", "echo", json!({}), false).await.unwrap()["caller"],
        "app"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_stopped_is_asked_of_the_parts() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    assert!(h.plugins.hears_session_stop());
    let s = Session {
        id: "s1".into(),
        cwd: "/w".into(),
        ..Default::default()
    };
    let n = h.plugins.session_stop(s).await.unwrap();
    assert_eq!(
        (n.plugin.as_str(), n.title.as_str(), n.body.as_deref()),
        ("probe", "probe: s1", Some("/w"))
    );
}

// 4rtofl/Gasho.Daemon#489, 8: as the hook of a session that stopped asks: of the sessions Gasho started alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_sessions_notification_is_what_a_component_says_of_a_session_gasho_started() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let (runner, _out) = runner(&h);
    // One with daemon.js alone has nothing to say of it.
    runner.update(vec![daemon_js("old")]);
    assert!(!runner.hears_session_stop());
    assert_eq!(runner.session_stop("s1").await, None);
    runner.update(vec![daemon_js("old"), entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    assert!(runner.hears_session_stop());
    let n = runner.session_stop("s1").await.unwrap();
    assert_eq!(
        (n.plugin.as_str(), n.title.as_str(), n.body.as_deref()),
        ("probe", "probe: s1", Some("/w"))
    );
    assert_eq!(runner.session_stop("not-gashos").await, None);
    assert_eq!(runner.session_stop("gone").await, None);
}

// 4rtofl/Gasho.Daemon#489, 3 and 4: beside a plugin with daemon.js alone, the components run and answer, also that of a
// plugin which has a daemon.js too (each entry here names one: `hash`).
#[tokio::test(flavor = "multi_thread")]
async fn the_components_answer_beside_a_plugin_with_daemon_js_alone() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let (runner, mut out) = runner(&h);
    runner.update(vec![daemon_js("old"), entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let mut ask = async |plugin: &str, session: Option<&str>| {
        let (session, params) = (session.map(str::to_string), Some(json!({"x": 1})));
        let echo = "echo".to_string();
        runner
            .request("r1".into(), plugin.into(), session, echo, params, 15_000, false, "app")
            .await;
        loop {
            let m: Value = serde_json::from_str(&out.recv().await.unwrap()).unwrap();
            if m["type"] == "plugin.response" {
                return m;
            }
        }
    };
    assert_eq!(ask("probe", None).await["result"]["params"], json!({"x": 1}));
    assert_eq!(ask("probe", Some("s1")).await["result"]["session"], "s1");
    assert_eq!(ask("probe", Some("gone")).await["error"], NO_SESSION);
    assert_eq!(ask("old", None).await["error"], crate::plugins::OLD_PLUGIN);
    assert_eq!(ask("probe", None).await["result"]["caller"], "app");
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_values_are_set_through_the_gasho_server_and_hub_has_no_part() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    let mut e = entry("probe", &h.sha, &[], &[]);
    e.shared.insert("k".into(), json!(1));
    h.plugins.update(vec![e.clone()]);
    h.running("probe").await;
    assert_eq!(
        h.call("probe", "shared-get", json!({"key": "k"}), false).await.unwrap()["value"],
        1
    );
    let plugins = h.plugins.clone();
    let set = tokio::spawn(async move {
        plugins
            .request(
                "r1",
                "probe",
                None,
                "shared-set".into(),
                Some(json!({"key": "k", "value": 2})),
                Duration::from_secs(15),
                false,
                "app",
            )
            .await
    });
    let request_id = loop {
        if let Some(DaemonToHub::PluginSharedSet {
            request_id, key, value, ..
        }) = h.sent.recv().await
        {
            assert_eq!((key.as_str(), value), ("k", json!(2)));
            break request_id;
        }
    };
    h.plugins.shared_result(&request_id, None);
    assert_eq!(set.await.unwrap().unwrap(), Some(json!({})));
    assert_eq!(
        h.call("probe", "shared-get", json!({"key": "k"}), false).await.unwrap()["value"],
        2
    );
    assert_eq!(
        h.call("probe", "hub", json!({}), false).await.unwrap()["user"],
        NOT_RELAYED
    );
    // A part is told of what it set itself too, once the Gasho server gives it to every part.
    e.shared.insert("k".into(), json!(2));
    assert_eq!(h.told(e).await, [json!({"what": "shared", "key": "k"})]);
}

// 4rtofl/Gasho.Epic#1478: settings changed while the part is starting are those it reads once it runs, and it is told
// once.
#[tokio::test(flavor = "multi_thread")]
async fn settings_changed_while_a_part_starts_reach_it() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let mut was = entry("probe", &h.sha, &[], &[]);
    was.settings.insert("mode".into(), json!("a"));
    let mut now = was.clone();
    now.settings.insert("mode".into(), json!("b"));
    h.change_while_starting(was, now.clone()).await;
    assert_eq!(
        h.call("probe", "info", json!({}), false).await.unwrap()["settings"],
        json!({"mode": "b"})
    );
    assert_eq!(h.told(now).await, [json!({"what": "settings", "key": null})]);
}

// 4rtofl/Gasho.Epic#1478: so are the shared values added, changed and removed meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn shared_values_changed_while_a_part_starts_reach_it() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let mut was = entry("probe", &h.sha, &[], &[]);
    for k in ["kept", "changed", "removed"] {
        was.shared.insert(k.into(), json!(1));
    }
    let mut now = was.clone();
    now.shared.insert("changed".into(), json!(2));
    now.shared.insert("added".into(), json!(3));
    now.shared.remove("removed");
    h.change_while_starting(was, now.clone()).await;
    for (k, v) in [
        ("kept", json!(1)),
        ("changed", json!(2)),
        ("added", json!(3)),
        ("removed", Value::Null),
    ] {
        let r = h.call("probe", "shared-get", json!({"key": k}), false).await.unwrap();
        assert_eq!(r["value"], v, "{k}");
    }
    let mut told: Vec<String> = h
        .told(now)
        .await
        .iter()
        .map(|t| format!("{} {}", t["what"].as_str().unwrap(), t["key"].as_str().unwrap()))
        .collect();
    told.sort();
    assert_eq!(told, ["shared added", "shared changed", "shared removed"]);
}

// 4rtofl/Gasho.Epic#1478: a part whose entry comes again unchanged while it starts is told nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_is_told_nothing_when_nothing_changed_while_it_started() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let mut e = entry("probe", &h.sha, &[], &[]);
    e.settings.insert("mode".into(), json!("a"));
    e.shared.insert("k".into(), json!(1));
    h.change_while_starting(e.clone(), e.clone()).await;
    assert_eq!(h.told(e).await, Vec::<Value>::new());
}

// 4rtofl/Gasho.Epic#1652: with the same component, an update that changes only what gasho-plugin.json declares (its
// permissions, its commands, whether it hears of a session that stopped) is what runs.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_declared_anew_with_the_same_component_is_what_runs() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let declared = |permissions: &[&str], commands: &[&str], hears_stop: bool| DaemonPluginEntry {
        session_stop: hears_stop.then_some(true),
        ..entry("probe", &h.sha, permissions, commands)
    };
    h.plugins.update(vec![declared(&[], &["echo"], false)]);
    h.running("probe").await;
    assert_eq!(h.run("echo", &["a"]).await, NO_PROCESS);

    h.plugins.update(vec![declared(&["process"], &["echo"], false)]);
    h.running("probe").await;
    assert_eq!(h.run("echo", &["a"]).await, "a\n");
    assert!(h.run("printf", &["a"]).await.starts_with(NOT_A_COMMAND));

    h.plugins
        .update(vec![declared(&["process"], &["echo", "printf"], false)]);
    h.running("probe").await;
    assert_eq!(h.run("printf", &["a"]).await, "a");
    assert!(!h.plugins.hears_session_stop());

    h.plugins
        .update(vec![declared(&["process"], &["echo", "printf"], true)]);
    h.running("probe").await;
    assert!(h.plugins.hears_session_stop());
}

// 4rtofl/Gasho.Epic#1652: so is what is declared anew while the part starts.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_declared_anew_while_a_part_starts_is_what_runs() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let was = entry("probe", &h.sha, &["process"], &["printf"]);
    let now = entry("probe", &h.sha, &["process"], &["echo"]);
    h.change_while_starting(was, now).await;
    assert_eq!(h.run("echo", &["a"]).await, "a\n");
    assert!(h.run("printf", &["a"]).await.starts_with(NOT_A_COMMAND));
}

// 4rtofl/Gasho.Epic#1652: a part that failed is started again when what is declared changes, and not when it comes again
// unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_failed_is_started_again_when_it_is_declared_anew() {
    let h = harness(b"not the component".to_vec());
    let other = cache::sha256_hex(b"another");
    h.plugins.update(vec![entry("probe", &other, &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    h.plugins.update(vec![entry("probe", &other, &[], &[])]);
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Failed);
    assert_eq!(h.fetched.load(Ordering::SeqCst), 1);
    h.plugins.update(vec![entry("probe", &other, &[], &["echo"])]);
    crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
}

// 4rtofl/Gasho.Epic#1652: settings and shared values alone are told to the part that runs: it is not started again.
#[tokio::test(flavor = "multi_thread")]
async fn settings_and_shared_values_alone_are_told_to_the_part_that_runs() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let mut e = entry("probe", &h.sha, &["process"], &["echo"]);
    h.plugins.update(vec![e.clone()]);
    h.running("probe").await;
    e.settings.insert("mode".into(), json!("b"));
    e.shared.insert("k".into(), json!(1));
    h.plugins.update(vec![e.clone()]);
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Running);
    assert_eq!(
        h.call("probe", "info", json!({}), false).await.unwrap()["settings"],
        json!({"mode": "b"})
    );
    assert_eq!(
        h.told(e).await,
        [
            json!({"what": "settings", "key": null}),
            json!({"what": "shared", "key": "k"})
        ]
    );
}

// 4rtofl/Gasho.Epic#1652: a version replaced while it started, whose failure comes late, leaves the new one alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_version_that_fails_late_leaves_the_new_one_running() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    h.plugins
        .update(vec![entry("probe", &cache::sha256_hex(b"old"), &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == 1).await;
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
    h.other_gate.add_permits(1);
    // Its start is over once only this test and the start of the new version hold the parts.
    crate::wasm_plugins::testing::until(|| Arc::strong_count(&h.plugins) == 2).await;
    assert_eq!(h.state("probe"), (DaemonPluginStatusState::Stopped, None));
    h.gate.add_permits(1);
    h.running("probe").await;
    assert_eq!(
        h.call("probe", "info", json!({}), false).await.unwrap()["version"],
        h.sha
    );
}

// ---- while a component is made ready (4rtofl/Gasho.Daemon#467) ----

// 完了の条件 1: a call that comes while the component is made ready is answered once it is; one whose time is up before
// says so, and never runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_waits_until_the_part_is_ready_for_as_long_as_it_may_take() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    let file = h.dir.path().join("data/probe/late");
    let late = h
        .plugins
        .request(
            "r1",
            "probe",
            None,
            "write".into(),
            Some(json!({"path": file, "text": "x"})),
            Duration::from_millis(50),
            true,
            "app",
        )
        .await;
    assert_eq!(late, Err(Fail::user("working server から応答がありません。")));
    let call = h.calling("echo", json!({"a": 1}));
    crate::wasm_plugins::testing::until(|| h.waiting("probe") == 1).await;
    assert!(!call.is_finished());
    h.gate.add_permits(1);
    assert_eq!(call.await.unwrap().unwrap().unwrap()["params"], json!({"a": 1}));
    assert!(!file.exists());
}

// 完了の条件 2: when it cannot be made ready, the calls that wait say why.
#[tokio::test(flavor = "multi_thread")]
async fn the_calls_that_wait_say_why_the_part_could_not_be_made_ready() {
    let h = held_harness(b"not the component".to_vec());
    h.plugins
        .update(vec![entry("probe", &cache::sha256_hex(b"another"), &[], &[])]);
    let calls = [h.calling("echo", json!({})), h.calling("info", json!({}))];
    crate::wasm_plugins::testing::until(|| h.waiting("probe") == 2).await;
    h.other_gate.add_permits(1);
    for c in calls {
        assert_eq!(c.await.unwrap(), Err(Fail::user(cache::SHA256_MISMATCH)));
    }
}

// 4rtofl/Gasho.Daemon#475, 11: a component waits for its turn to be compiled, and is not compiled when its plugin is
// removed meanwhile; the others go on.
#[tokio::test(flavor = "multi_thread")]
async fn a_component_that_waits_to_be_compiled_is_not_once_its_plugin_is_removed() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let held = h.plugins.turns.turn(0).await;
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.plugins.turns.waiting() == 1).await;
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Stopped);
    h.plugins.update(vec![]);
    drop(held);
    let turn = tokio::time::timeout(Duration::from_secs(10), h.plugins.turns.turn(0));
    drop(turn.await.unwrap());
    let engine = h.plugins.engine().unwrap().0;
    let cache = ComponentCache::new(h.dir.path().join("cache"));
    assert!(!cache.has_compiled(engine.engine(), &h.sha));
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    assert!(cache.has_compiled(engine.engine(), &h.sha));
}

// 完了の条件 3: so do a view's render, its events and the contributions, in the order they came: a view closed meanwhile
// is not made (4rtofl/Gasho.Daemon#475, 12).
#[tokio::test(flavor = "multi_thread")]
async fn renders_events_and_contributions_wait_until_the_part_is_ready_in_their_order() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes.clone());
    // Compiled before: that is not in the time they have.
    let engine = h.plugins.engine().unwrap().0;
    ComponentCache::new(h.dir.path().join("cache"))
        .load(engine.engine(), &h.sha, &bytes)
        .unwrap();
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    let toast = json!({"action": "toast", "key": "k", "value": {"tag": "none"}});
    let mut drawing = Box::pin(h.plugins.render("probe", "v1".into(), h.view("ok")));
    let mut other = Box::pin(h.plugins.render("probe", "v2".into(), h.view("ok")));
    let mut pressing = Box::pin(h.plugins.event("r1", "probe", Some("v1".into()), None, &toast));
    let mut listing = Box::pin(
        h.plugins
            .contributions("probe", "worktree-tabs".into(), None, None, h.view("").app),
    );
    // Polled once, each has been asked.
    assert!(futures_util::FutureExt::now_or_never(&mut drawing).is_none());
    assert!(futures_util::FutureExt::now_or_never(&mut other).is_none());
    assert!(futures_util::FutureExt::now_or_never(&mut pressing).is_none());
    assert!(futures_util::FutureExt::now_or_never(&mut listing).is_none());
    h.plugins.close("probe", "v1".into());
    assert_eq!(h.waiting("probe"), 5);
    h.gate.add_permits(1);
    let (drawn, other, pressed, listed) = tokio::join!(drawing, other, pressing, listing);
    assert_eq!(drawn, Err(CLOSED.into()));
    assert_eq!(other.unwrap().tree["nodes"][1]["part"]["val"]["text"], "instance v2");
    assert_eq!(pressed, Err(NO_VIEW.into()));
    assert_eq!(listed.unwrap().tree["nodes"][0]["part"]["val"]["view"], "pr");
    h.plugins.close("probe", "v2".into());
    h.answers("dropped", json!(["v2"])).await;
}

// 完了の条件 4 and 5: the version before answers until the new one is ready; then the new one takes the calls, and the
// one before ends those it took, also after its `stop`.
#[tokio::test(flavor = "multi_thread")]
async fn the_version_before_answers_until_the_new_one_is_ready_and_ends_the_calls_it_took() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    h.gate.add_permits(1);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let data = h.dir.path().join("data/probe");
    let taken = h.calling("wait-file", json!({"path": data.join("go")}));
    h.answers("waiting-calls", json!(1)).await;

    h.plugins.update(vec![entry("probe", &h.next, &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
    assert_eq!(h.version().await, h.sha);
    let st = h.plugins.status().remove(0);
    assert_eq!(
        (st.state, st.sha256.as_deref()),
        (DaemonPluginStatusState::Running, Some(h.sha.as_str()))
    );
    assert!(!data.join("stopped").exists());

    h.other_gate.add_permits(1);
    h.running("probe").await;
    assert_eq!(h.version().await, h.next);
    crate::wasm_plugins::testing::until(|| data.join("stopped").exists()).await;
    assert_eq!(h.version().await, h.next);
    assert!(!taken.is_finished());
    std::fs::write(data.join("go"), "").unwrap();
    assert_eq!(
        taken.await.unwrap(),
        Ok(Some(json!({"version": h.sha, "stopped": true})))
    );
}

// What a command may be (4rtofl/Gasho.Daemon#455) and how much may be given (#456) hold as well for the calls that waited
// for the part, and for those the version before goes on with once it is replaced.
#[tokio::test(flavor = "multi_thread")]
async fn the_rules_and_the_limits_hold_for_the_calls_that_waited_and_for_those_a_replaced_part_goes_on_with() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let refused = [
        (json!({"command": "sh", "args": []}), NOT_A_COMMAND),
        (json!({"command": "claude", "args": [], "cwd": "/"}), BAD_CWD),
        (
            json!({"command": "claude", "args": [], "env": {"LD_PRELOAD": "x"}}),
            "コマンドに渡せる環境変数は、",
        ),
        (
            json!({"command": "claude", "args": [], "stdin": "x".repeat(5 << 20)}),
            GIVEN_TOO_MUCH,
        ),
    ];
    let said = |r: Result<Option<Value>, Fail>| r.unwrap().unwrap()["error"].as_str().unwrap().to_string();
    h.plugins
        .update(vec![entry("probe", &h.sha, &["process"], &["claude"])]);
    let waited: Vec<_> = refused.iter().map(|(p, _)| h.calling("run", p.clone())).collect();
    crate::wasm_plugins::testing::until(|| h.waiting("probe") == refused.len()).await;
    h.gate.add_permits(1);
    for (call, (_, why)) in waited.into_iter().zip(&refused) {
        let said = said(call.await.unwrap());
        assert!(said.starts_with(why), "{said}");
    }

    h.running("probe").await;
    let go = h.dir.path().join("data/probe/go");
    let then = |params: &Value| {
        let then = json!({"method": "run", "params": params});
        h.calling("wait-file", json!({"path": go, "then": then}))
    };
    let taken: Vec<_> = refused.iter().map(|(p, _)| then(p)).collect();
    let runs = then(&json!({"command": "claude", "args": ["-p"], "stdin": "q"}));
    h.answers("waiting-calls", json!(refused.len() + 1)).await;
    // The new version may run sh, and not claude: what the one before may run is its own.
    h.other_gate.add_permits(1);
    h.plugins.update(vec![entry("probe", &h.next, &["process"], &["sh"])]);
    h.running("probe").await;
    assert_eq!(h.version().await, h.next);
    std::fs::write(&go, "").unwrap();
    for (call, (_, why)) in taken.into_iter().zip(&refused) {
        let said = said(call.await.unwrap());
        assert!(said.starts_with(why), "{said}");
    }
    let ran = runs.await.unwrap().unwrap().unwrap();
    assert!(ran["stdout"].as_str().unwrap().contains("args=-p stdin=q"), "{ran}");
}

// 完了の条件 5: the views the part before had drawn are drawn again. The Gasho server asks for it when the SHA-256
// changes; with the same one (gasho-plugin.json declares something else), gasho-daemon does.
#[tokio::test(flavor = "multi_thread")]
async fn the_views_of_a_part_replaced_by_the_same_component_are_asked_to_be_drawn_again() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
    h.plugins.update(vec![entry("probe", &h.sha, &["process"], &["echo"])]);
    h.running("probe").await;
    let wants = json!({"type": "plugin.view.invalidate", "plugin": "probe", "instance": "v1"});
    crate::wasm_plugins::testing::until(|| {
        std::iter::from_fn(|| h.sent.try_recv().ok()).any(|m| serde_json::to_value(m).unwrap() == wants)
    })
    .await;
    h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
}

// 完了の条件 6: turned off, removed, or gasho-daemon ending: the calls that wait fail at once, and nothing is made ready
// any more. A call a part took before it is turned off is still answered.
#[tokio::test(flavor = "multi_thread")]
async fn turned_off_or_removed_the_calls_that_wait_fail_and_nothing_is_made_ready_any_more() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    let on = entry("probe", &h.sha, &[], &[]);
    let off = DaemonPluginEntry {
        run: false,
        ..on.clone()
    };
    for (i, now) in [vec![off.clone()], Vec::new()].into_iter().enumerate() {
        h.plugins.update(vec![on.clone()]);
        let call = h.calling("echo", json!({}));
        crate::wasm_plugins::testing::until(|| h.waiting("probe") == 1).await;
        crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == i + 1).await;
        h.plugins.update(now);
        assert_eq!(call.await.unwrap(), Err(Fail::user(NOT_RUNNING)));
        // Only this test holds the parts.
        crate::wasm_plugins::testing::until(|| Arc::strong_count(&h.plugins) == 1).await;
        assert_eq!(h.state("probe"), (DaemonPluginStatusState::Off, None));
    }

    h.gate.add_permits(1);
    h.plugins.update(vec![on.clone()]);
    h.running("probe").await;
    let go = h.dir.path().join("data/probe/go");
    let taken = h.calling("wait-file", json!({"path": go}));
    h.answers("waiting-calls", json!(1)).await;
    h.plugins.update(vec![off]);
    let e = h.call("probe", "echo", json!({}), false).await;
    assert_eq!(e, Err(Fail::user(NOT_RUNNING)));
    std::fs::write(&go, "").unwrap();
    assert_eq!(taken.await.unwrap().unwrap().unwrap()["version"], h.sha);

    let h = held_harness(b"not got".to_vec());
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    let call = h.calling("echo", json!({}));
    crate::wasm_plugins::testing::until(|| h.waiting("probe") == 1).await;
    h.plugins.stop_all().await;
    assert_eq!(call.await.unwrap(), Err(Fail::user(NOT_RUNNING)));
}

// 完了の条件 7: when the new version cannot be made ready, the one before goes on answering; plugin.status says why.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_that_fails_leaves_the_one_before_answering_and_the_status_says_why() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let was = entry("probe", &h.sha, &[], &[]);
    h.plugins.update(vec![was.clone()]);
    h.running("probe").await;
    h.plugins
        .update(vec![entry("probe", &cache::sha256_hex(b"another"), &[], &[])]);
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    let st = h.plugins.status().remove(0);
    assert_eq!(
        (st.error.as_deref(), st.sha256.as_deref()),
        (Some(cache::SHA256_MISMATCH), Some(h.sha.as_str()))
    );
    assert_eq!(h.version().await, h.sha);
    assert!(!h.dir.path().join("data/probe/stopped").exists());
    // Given back the version that runs, nothing has failed.
    h.plugins.update(vec![was]);
    assert_eq!(h.state("probe"), (DaemonPluginStatusState::Running, None));
}

// 4rtofl/Gasho.Daemon#462, 10: while a new version is made ready, and once it could not be, the one before, which goes on
// answering, is told of settings and shared values; given back its version, it is not told of them again.
#[tokio::test(flavor = "multi_thread")]
async fn the_version_before_is_told_of_settings_and_shared_values_while_a_new_one_does_not_run() {
    let Some(bytes) = probe() else { return };
    let h = held_harness(bytes);
    h.gate.add_permits(1);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let has = async |mode: &str, k: u32| {
        let info = h.call("probe", "info", json!({}), false).await.unwrap();
        assert_eq!(
            (&info["version"], &info["settings"]["mode"]),
            (&json!(h.sha), &json!(mode))
        );
        let shared = h.call("probe", "shared-get", json!({"key": "k"}), false).await.unwrap();
        assert_eq!(shared["value"], json!(k));
    };

    let mut e = entry("probe", &cache::sha256_hex(b"another"), &[], &[]);
    h.plugins.update(vec![e.clone()]);
    crate::wasm_plugins::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
    e.settings.insert("mode".into(), json!("made ready"));
    e.shared.insert("k".into(), json!(1));
    h.plugins.update(vec![e.clone()]);
    has("made ready", 1).await;

    h.other_gate.add_permits(1);
    crate::wasm_plugins::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    e.settings.insert("mode".into(), json!("failed"));
    e.shared.insert("k".into(), json!(2));
    h.plugins.update(vec![e.clone()]);
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Failed);
    has("failed", 2).await;

    e.wasm = entry("probe", &h.sha, &[], &[]).wasm;
    h.plugins.update(vec![e.clone()]);
    assert_eq!(h.state("probe"), (DaemonPluginStatusState::Running, None));
    has("failed", 2).await;
    let (settings, shared) = (
        json!({"what": "settings", "key": null}),
        json!({"what": "shared", "key": "k"}),
    );
    assert_eq!(
        h.told(e).await,
        [&settings, &shared, &settings, &shared].map(Value::clone)
    );
}

// 完了の条件 6: the daemon part's hub.call goes to the Gasho server (plugin.hub.call) when it relays it (hub.features
// "plugin.hub"), and gives the part the hub part's answer (plugin.hub.result); a Gasho server that does not say so (an
// older one) gets none, and the part is told that it cannot pass the call on.
#[tokio::test(flavor = "multi_thread")]
async fn hub_call_goes_through_the_gasho_server_to_the_hub_part() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    assert_eq!(
        h.call("probe", "hub", json!({}), false).await.unwrap()["user"],
        NOT_RELAYED
    );

    h.plugins.relays_hub_calls(true);
    let ask = |plugins: Arc<WasmPlugins>| {
        tokio::spawn(async move {
            plugins
                .request(
                    "r1",
                    "probe",
                    None,
                    "hub".into(),
                    Some(json!({})),
                    Duration::from_secs(15),
                    false,
                    "app",
                )
                .await
        })
    };
    let call = ask(h.plugins.clone());
    let request_id = loop {
        if let Some(DaemonToHub::PluginHubCall {
            request_id,
            plugin,
            method,
            params,
        }) = h.sent.recv().await
        {
            assert_eq!((plugin.as_str(), method.as_str()), ("probe", "x"));
            assert_eq!(params, Some(json!({})));
            break request_id;
        }
    };
    h.plugins.hub_result(&request_id, Some(json!({"from": "hub"})), None);
    let r = call.await.unwrap().unwrap().unwrap();
    assert_eq!(r["result"], json!({"from": "hub"}).to_string());

    // An error of the Gasho server (or of the hub part) is the part's user error.
    let call = ask(h.plugins.clone());
    let request_id = loop {
        if let Some(DaemonToHub::PluginHubCall { request_id, .. }) = h.sent.recv().await {
            break request_id;
        }
    };
    h.plugins
        .hub_result(&request_id, None, Some("hub の part が動いていません。".into()));
    assert_eq!(
        call.await.unwrap().unwrap().unwrap()["user"],
        "hub の part が動いていません。"
    );

    h.plugins.relays_hub_calls(false);
    assert_eq!(
        h.call("probe", "hub", json!({}), false).await.unwrap()["user"],
        NOT_RELAYED
    );
}

/// The tests' hub part (plugin-host/probe, GASHO_HUB_PROBE); none (and a note) where it was not built.
fn hub_probe() -> Option<Vec<u8>> {
    match std::env::var("GASHO_HUB_PROBE") {
        Ok(p) => Some(std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))),
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI builds the probe: GASHO_HUB_PROBE is missing"
            );
            eprintln!("no GASHO_HUB_PROBE: the hub part is not run (plugin-host/README.md)");
            None
        }
    }
}

/// gasho-plugin-host as cargo built it with these tests (cargo test --workspace builds it for its own tests), the
/// newest: in a folder above the tests' executable (target/debug), its deps/, or where cargo builds it
/// (target/debug/build/gasho-plugin-host/<hash>/out/), named gasho-plugin-host or gasho-plugin-host-<hash>;
/// GASHO_PLUGIN_HOST names another. None (and a note) where it is not there.
fn plugin_host() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("GASHO_PLUGIN_HOST") {
        return Some(p.into());
    }
    let exe = std::env::current_exe().unwrap();
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    for d in exe.ancestors().skip(1).take(6) {
        dirs.push(d.to_path_buf());
        dirs.push(d.join("deps"));
        if let Ok(builds) = std::fs::read_dir(d.join("build").join("gasho-plugin-host")) {
            dirs.extend(builds.flatten().map(|b| b.path().join("out")));
        }
    }
    let is_it = |name: &str| {
        name == "gasho-plugin-host"
            || name
                .strip_prefix("gasho-plugin-host-")
                .is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let newest = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|e| e.flatten())
        .filter(|e| e.file_name().to_str().is_some_and(is_it))
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            Some((m.modified().ok()?, e.path()))
        })
        .max()
        .map(|(_, p)| p);
    if newest.is_some() {
        return newest;
    }
    assert!(
        std::env::var_os("CI").is_none(),
        "CI builds gasho-plugin-host (cargo test --workspace): it is not in a folder above {}",
        exe.display()
    );
    eprintln!(
        "no gasho-plugin-host above {}: the hub part is not run (cargo test --workspace)",
        exe.display()
    );
    None
}

/// gasho-plugin-host, started as gasho-hub starts it (its socket at fd 3), and spoken to in lines of JSON.
struct PluginHost {
    _child: tokio::process::Child,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

impl PluginHost {
    async fn start(bin: &std::path::Path, cache_dir: &std::path::Path) -> Self {
        use std::os::fd::AsRawFd as _;
        use tokio::io::AsyncBufReadExt as _;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let fd = theirs.as_raw_fd();
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg("--cache-dir")
            .arg(cache_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true);
        // SAFETY: only dup2 and fcntl between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                if fd == 3 {
                    let flags = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                } else if libc::dup2(fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        drop(theirs);
        ours.set_nonblocking(true).unwrap();
        let (r, writer) = tokio::net::UnixStream::from_std(ours).unwrap().into_split();
        let mut host = Self {
            _child: child,
            lines: tokio::io::BufReader::new(r).lines(),
            writer,
        };
        host.until(|m| m["type"] == "hello", Duration::from_secs(10)).await;
        host
    }

    async fn send(&mut self, m: Value) {
        use tokio::io::AsyncWriteExt as _;
        let mut line = m.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
    }

    /// The first message `want` takes, within `wait` (the others are dropped).
    async fn until(&mut self, want: impl Fn(&Value) -> bool, wait: Duration) -> Value {
        let until = tokio::time::Instant::now() + wait;
        loop {
            let line = match tokio::time::timeout_at(until, self.lines.next_line()).await {
                Ok(Ok(Some(l))) => l,
                Ok(r) => panic!("gasho-plugin-host closed the socket: {r:?}"),
                Err(_) => panic!("gasho-plugin-host said no such message within {wait:?}"),
            };
            let m: Value = serde_json::from_str(&line).unwrap();
            if want(&m) {
                return m;
            }
        }
    }
}

// 完了の条件 6, from one end to the other: the daemon part's hub.call reaches the hub part that gasho-plugin-host runs,
// passed on as gasho-hub passes it (plugin.hub.call to plugin.request with the caller "daemon" and the working server;
// plugin.response to plugin.hub.result), and the daemon part gets what the hub part's method answered.
#[tokio::test(flavor = "multi_thread")]
async fn hub_call_reaches_the_hub_part_that_gasho_plugin_host_runs() {
    let Some(bytes) = probe() else { return };
    let Some(hub_bytes) = hub_probe() else { return };
    let Some(bin) = plugin_host() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.plugins.relays_hub_calls(true);

    let mut hub = PluginHost::start(&bin, &h.dir.path().join("hub-cache")).await;
    let wasm = h.dir.path().join("hub.wasm");
    std::fs::write(&wasm, &hub_bytes).unwrap();
    hub.send(json!({
        "type": "daemons",
        "machines": [{"id": "m1", "name": "test", "online": true, "plugins": {}}],
        "sessions": [],
        "worktrees": [],
    }))
    .await;
    hub.send(json!({
        "type": "plugin.start", "plugin": "probe", "version": "1.0.0", "api": "2.0",
        "sha256": cache::sha256_hex(&hub_bytes), "path": wasm, "dataDir": h.dir.path().join("hub-data/probe"),
        "settings": {}, "shared": {},
    }))
    .await;
    hub.until(
        |m| {
            m["type"] == "plugin.status"
                && m["plugins"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|s| s["id"] == "probe" && s["state"] == "running"))
        },
        Duration::from_secs(240),
    )
    .await;

    let plugins = h.plugins.clone();
    let call = tokio::spawn(async move {
        plugins
            .request(
                "r1",
                "probe",
                None,
                "hub".into(),
                Some(json!({"method": "echo", "params": {"from": "daemon"}})),
                Duration::from_secs(60),
                false,
                "app",
            )
            .await
    });
    // What gasho-hub does with it.
    let (request_id, method, params) = loop {
        if let Some(DaemonToHub::PluginHubCall {
            request_id,
            plugin,
            method,
            params,
        }) = h.sent.recv().await
        {
            assert_eq!(plugin, "probe");
            break (request_id, method, params);
        }
    };
    hub.send(json!({
        "type": "plugin.request", "requestId": "h1", "plugin": "probe", "method": method, "params": params,
        "timeoutMs": 30_000, "caller": "daemon", "machine": "m1",
    }))
    .await;
    let r = hub
        .until(
            |m| m["type"] == "plugin.response" && m["requestId"] == "h1",
            Duration::from_secs(60),
        )
        .await;
    h.plugins.hub_result(
        &request_id,
        r.get("result").cloned(),
        r.get("error").and_then(Value::as_str).map(str::to_string),
    );
    let r = call.await.unwrap().unwrap().unwrap();
    let echo: Value = serde_json::from_str(r["result"].as_str().unwrap()).unwrap();
    assert_eq!(echo["params"], json!({"from": "daemon"}));
    assert_eq!(echo["caller"], "daemon");
    assert_eq!(echo["machine"], "m1");
}

// A call that the Gasho server sends with a caller (daemons.call of the hub part: "hub") gets it as call-context.caller.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_the_hub_part_has_the_caller_hub() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    let r = h
        .plugins
        .request(
            "r1",
            "probe",
            None,
            "echo".into(),
            Some(json!({})),
            Duration::from_secs(15),
            false,
            "hub",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(r["caller"], "hub");
}

// ---- the commands of the parts when gasho-daemon ends (4rtofl/Gasho.Daemon#469) ----

/// Whether the process `pid` is there.
fn alive(pid: i32) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Far less than a command is given after SIGTERM: what is still there after this was left behind.
async fn gone_at_once(pid: i32) {
    for _ in 0..20 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{pid} is still there");
}

impl H {
    /// A harness whose "probe" may run sh, once it runs.
    async fn with_sh(bytes: Vec<u8>) -> H {
        let h = harness(bytes);
        h.plugins.update(vec![entry("probe", &h.sha, &["process"], &["sh"])]);
        h.running("probe").await;
        h
    }

    /// Runs `script` with sh by `method` ("run" or "spawn"), answered in a task of its own.
    fn sh(&self, method: &str, script: &str) -> tokio::task::JoinHandle<Result<Option<Value>, Fail>> {
        self.calling(method, json!({"command": "sh", "args": ["-c", script], "stdin": ""}))
    }

    /// The pid a script wrote to `name`, in the data-dir, once it is there.
    async fn pid(&self, name: &str) -> i32 {
        let file = self.dir.path().join("data/probe").join(name);
        let read = || std::fs::read_to_string(&file).ok()?.strip_suffix('\n')?.parse().ok();
        crate::wasm_plugins::testing::until(|| read().is_some()).await;
        read().unwrap()
    }
}

/// Goes on for a minute, whatever it is told but SIGKILL.
const STUBBORN: &str = "trap '' TERM; i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";

// 完了の条件 1: a command that ignores SIGTERM is not there any more once gasho-daemon ends, nor what it started.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_that_ignores_sigterm_does_not_outlive_gasho_daemon() {
    let Some(bytes) = probe() else { return };
    let h = H::with_sh(bytes).await;
    let _spawned = h.sh("spawn", &format!("trap '' TERM; echo $$ > spawned; {STUBBORN}"));
    let _ran = h.sh(
        "run",
        &format!("trap '' TERM; ({STUBBORN}) & echo $! > child; echo $$ > ran; {STUBBORN}"),
    );
    let pids = [h.pid("spawned").await, h.pid("ran").await, h.pid("child").await];
    let started = std::time::Instant::now();
    h.plugins.stop_all().await;
    for pid in pids {
        gone_at_once(pid).await;
    }
    // A few seconds, so that an update's new version starts soon.
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

// 完了の条件 2: the command the plugin stopped has ended, and a child of it that ignores SIGTERM has not.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_that_ignores_sigterm_does_not_outlive_gasho_daemon_when_its_command_was_stopped() {
    let Some(bytes) = probe() else { return };
    let h = H::with_sh(bytes).await;
    // The child holds none of the command's output open.
    let script = format!(
        "(trap '' TERM; echo > ready; {STUBBORN}) </dev/null >/dev/null 2>&1 & \
         until [ -e ready ]; do sleep 0.05; done; echo $! > child; echo $$ > command; wait"
    );
    // Its time is up.
    let params = json!({"command": "sh", "args": ["-c", script], "timeoutMs": 3000});
    let r = h.call("probe", "run", params, false).await.unwrap();
    assert_eq!(r["killed"], true, "{r}");
    let (command, child) = (h.pid("command").await, h.pid("child").await);
    crate::wasm_plugins::testing::until(|| !alive(command)).await;
    assert!(alive(child));
    h.plugins.stop_all().await;
    gone_at_once(child).await;
}

// 完了の条件 3: with no command running, gasho-daemon ends as soon as the parts have; what a command left on purpose
// when it ended by itself stays.
#[tokio::test(flavor = "multi_thread")]
async fn with_no_command_running_gasho_daemon_ends_without_a_wait() {
    let Some(bytes) = probe() else { return };
    let h = H::with_sh(bytes).await;
    let left = h.sh("run", "sleep 60 </dev/null >/dev/null 2>&1 & echo $! > left");
    left.await.unwrap().unwrap();
    let left = h.pid("left").await;
    let started = std::time::Instant::now();
    h.plugins.stop_all().await;
    let took = started.elapsed();
    let stayed = alive(left);
    // SAFETY: kill(2) of the sleep started above.
    unsafe { libc::kill(left, libc::SIGKILL) };
    assert!(stayed);
    // Less than a command is given after SIGTERM.
    assert!(took < Duration::from_secs(3), "{took:?}");
}

// Once the parts have been stopped, none that is still at work starts another command.
#[tokio::test(flavor = "multi_thread")]
async fn no_command_starts_once_gasho_daemon_ends() {
    let h = harness(b"no component".to_vec());
    h.plugins.stop_all().await;
    let mut c = tokio::process::Command::new("true");
    c.process_group(0);
    let e = h.plugins.commands.spawn(&mut c).err().unwrap();
    assert_eq!(e.to_string(), STOPPED);
}

// ---- plugin API 2.1 (4rtofl/Gasho.Daemon#462) ----

/// `error` of what the probe's method says.
fn error_of(r: &Value) -> &str {
    // Of an exec-error, or of a plugin-error for the person.
    let e = r["error"].as_str().or(r["user"].as_str());
    e.unwrap_or_else(|| panic!("no error: {r}"))
}

// 完了の条件 1 of 4rtofl/Gasho.Daemon#462 and #474, and 1 to 3 of #561: the components built for plugin API 2.0 to 2.3
// run, and draw their views with the parts they were built with (one for 2.3 is built with the WIT of 2.2, which 2.3
// did not change); one for 2.4 is not taken.
#[tokio::test(flavor = "multi_thread")]
async fn components_for_2_0_to_2_3_run_and_one_for_2_4_is_not_taken() {
    for api in ["2.0", "2.1", "2.2", "2.3"] {
        assert!(runs_component(&entry_for(api, "p", "00", &[])), "{api}");
    }
    assert!(!runs_component(&entry_for("2.4", "p", "00", &[])));
    let (Some(first), Some(second), Some(third)) = (probe_2_0(), probe_2_1(), probe()) else {
        return;
    };
    assert_ne!(cache::sha256_hex(&first), cache::sha256_hex(&second));
    let built = [
        ("2.0", first, 1),
        ("2.1", second, 1),
        ("2.2", third.clone(), 2),
        ("2.3", third, 2),
    ];
    for (api, bytes, revision) in built {
        let h = harness(bytes);
        h.plugins.update(vec![entry_for(api, "probe", &h.sha, &[])]);
        h.running("probe").await;
        let r = h.call("probe", "echo", json!({"a": 1}), false).await.unwrap();
        assert_eq!(r["params"], json!({"a": 1}), "{api}");
        let info = h.call("probe", "info", json!({}), false).await.unwrap();
        assert_eq!(info["api"], "2.3", "{api}");
        let t = h.plugins.render("probe", "v".into(), h.view("ok")).await.unwrap();
        assert_eq!(t.revision, revision, "{api}");
        let t = h
            .plugins
            .contributions("probe", "none".into(), None, None, h.view("").app)
            .await
            .unwrap();
        assert_eq!((t.revision, &t.tree["nodes"]), (revision, &json!([])), "{api}");
        h.plugins.stop_all().await;
    }
}

// 完了の条件 2: for a plugin of 2.1, gh is not run without github.read and github.write; for one of 2.0, as before.
#[tokio::test(flavor = "multi_thread")]
async fn gh_needs_its_permissions_from_2_1_on() {
    let read = json!({"args": ["issue", "list", "--repo", "o/r"], "repo": "o/r"});
    let write = json!({"args": ["issue", "pin", "1", "--repo", "o/r"], "repo": "o/r"});
    let url = "https://github.com/user-attachments/assets/6ccdf6c6-91fd-4d53-86ba-ef9e6236b80e";
    if let Some(bytes) = probe() {
        let h = harness(bytes);
        h.plugins.update(vec![
            entry_for("2.1", "none", &h.sha, &[]),
            entry_for("2.1", "reads", &h.sha, &["github.read"]),
            entry_for("2.1", "writes", &h.sha, &["github.write"]),
        ]);
        for id in ["none", "reads", "writes"] {
            h.running(id).await;
        }
        let no_read = "このプラグインには、GitHub を読む権限（github.read）がありません。";
        let no_write = "このプラグインには、GitHub を変える権限（github.write）がありません。";
        for id in ["none", "writes"] {
            let r = h.call(id, "gh-read", read.clone(), true).await.unwrap();
            assert_eq!(error_of(&r), no_read);
            assert_eq!(r["forPerson"], true);
            let r = h.call(id, "attachment", json!({"url": url}), true).await.unwrap();
            assert_eq!(error_of(&r), no_read);
        }
        for id in ["none", "reads"] {
            let r = h.call(id, "gh-write", write.clone(), true).await.unwrap();
            assert_eq!(error_of(&r), no_write);
        }
        let r = h.call("reads", "gh-read", read.clone(), false).await.unwrap();
        assert_eq!(r["stdout"], "issue list --repo o/r ");
        // Past the permission: a URL that is not one of an attachment is refused, with nobody asked.
        let elsewhere = json!({"url": "https://example.com/a.png"});
        let r = h.call("reads", "attachment", elsewhere, false).await.unwrap();
        assert_eq!(error_of(&r), attachments::NOT_AN_ATTACHMENT);
        let r = h.call("writes", "gh-write", write.clone(), false).await.unwrap();
        assert_eq!(error_of(&r), READ_ONLY);
        let r = h.call("writes", "gh-write", write.clone(), true).await.unwrap();
        assert_eq!(r["stdout"], "issue pin 1 --repo o/r ");
    }
    let Some(bytes) = probe_2_0() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry_for("2.0", "probe", &h.sha, &[])]);
    h.running("probe").await;
    for (method, args) in [("gh-read", read), ("gh-write", write)] {
        let want = args["args"]
            .as_array()
            .unwrap()
            .iter()
            .fold(String::new(), |all, a| all + a.as_str().unwrap() + " ");
        let r = h.call("probe", method, args, true).await.unwrap();
        assert_eq!(r["stdout"], want, "{method}");
    }
}

// 完了の条件 6 and 7: files, only with files.read; those outside the repositories are refused (files/tests.rs).
#[tokio::test(flavor = "multi_thread")]
async fn files_of_a_repository_are_read_only_with_files_read() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![
        entry_for("2.1", "none", &h.sha, &["github.read", "session.read", "session.ask"]),
        entry_for("2.1", "reads", &h.sha, &["files.read"]),
    ]);
    h.running("none").await;
    h.running("reads").await;
    let root = h.dir.path().canonicalize().unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git/objects")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join("a.txt"), "中身").unwrap();
    std::fs::write(root.join("secret.txt"), "secret").unwrap();
    let path = |p: &str| json!({"path": root.join(p)});
    for method in ["stat", "read-folder", "read-text", "real-path"] {
        let r = h.call("none", method, path("repo/a.txt"), false).await.unwrap();
        assert_eq!(
            error_of(&r),
            "このプラグインには、リポジトリのファイルを読む権限（files.read）がありません。",
            "{method}"
        );
        let r = h.call("reads", method, path("secret.txt"), false).await.unwrap();
        assert_eq!(error_of(&r), files::OUTSIDE, "{method}");
    }
    let r = h.call("reads", "read-text", path("repo/a.txt"), false).await.unwrap();
    assert_eq!(r, json!({"text": "中身"}));
    let r = h.call("reads", "stat", path("repo/a.txt"), false).await.unwrap();
    assert_eq!((&r["kind"], &r["size"]), (&json!("file"), &json!(6)));
    let r = h.call("reads", "stat", path("none"), false).await.unwrap();
    assert_eq!(r, Value::Null);
    let r = h.call("reads", "read-folder", path("repo"), false).await.unwrap();
    assert_eq!(r, json!([[".git", "folder"], ["a.txt", "file"]]));
    let r = h
        .call("reads", "real-path", path("repo/.git/../a.txt"), false)
        .await
        .unwrap();
    assert_eq!(r, path("repo/a.txt"));
}

// 完了の条件 5 and 7: messages, only with session.read: the newest, 50 at most, the oldest first.
#[tokio::test(flavor = "multi_thread")]
async fn messages_are_given_only_with_session_read_and_50_at_most() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![
        entry_for("2.1", "none", &h.sha, &["session.input", "files.read"]),
        entry_for("2.1", "reads", &h.sha, &["session.read"]),
    ]);
    h.running("none").await;
    h.running("reads").await;
    let r = h.call("none", "messages", json!({"id": "s1"}), false).await.unwrap();
    assert_eq!(
        error_of(&r),
        "このプラグインには、セッションの会話を読む権限（session.read）がありません。"
    );
    let r = h
        .call("reads", "messages", json!({"id": "s1", "max": 2}), false)
        .await
        .unwrap();
    assert_eq!(
        r,
        json!([
            {"id": "m58", "role": "user", "text": "発言 58", "at": 1058},
            {"id": "m59", "role": "assistant", "text": "発言 59", "at": 1059},
        ])
    );
    let r = h
        .call("reads", "messages", json!({"id": "s1", "max": 1000}), false)
        .await
        .unwrap();
    assert_eq!(r.as_array().unwrap().len(), 50);
    let r = h.call("reads", "messages", json!({"id": "gone"}), false).await.unwrap();
    assert_eq!(error_of(&r), NO_SESSION);
}

// 完了の条件 7 and 8: a copy of a session is asked only with session.ask, and stopped when the part lets go of asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_asked_only_with_session_ask_and_stopped_once_let_go() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![
        entry_for("2.1", "none", &h.sha, &["session.read"]),
        entry_for("2.1", "asks", &h.sha, &["session.ask"]),
    ]);
    h.running("none").await;
    h.running("asks").await;
    let no_ask = "このプラグインには、セッションの写しに聞く権限（session.ask）がありません。";
    let ask = json!({"id": "s1", "prompt": "何をしている？", "model": "haiku", "timeoutMs": 20_000});
    let r = h.call("none", "ask", ask.clone(), false).await.unwrap();
    assert_eq!(error_of(&r), no_ask);
    let r = h.call("none", "can-ask", json!({"id": "s1"}), false).await.unwrap();
    assert_eq!(r, json!({"ok": false, "why": no_ask}));
    assert!(h.host.asked.lock().unwrap().is_empty());

    let r = h.call("asks", "can-ask", json!({"id": "s1"}), false).await.unwrap();
    assert_eq!(r, json!({"ok": true}));
    let r = h.call("asks", "can-ask", json!({"id": "gone"}), false).await.unwrap();
    assert_eq!(r, json!({"ok": false, "why": NO_SESSION}));
    let r = h.call("asks", "ask", ask, false).await.unwrap();
    assert_eq!(r, json!({"answer": "答え：何をしている？"}));
    let options = AskOptions {
        model: Some("haiku".into()),
        effort: None,
        timeout_ms: Some(20_000),
    };
    assert_eq!(*h.host.asked.lock().unwrap(), [("何をしている？".to_string(), options)]);
    assert_eq!(h.host.stopped.load(Ordering::SeqCst), 0);
    let wait = json!({"id": "s1", "prompt": "待つ"});
    assert_eq!(h.call("asks", "ask-drop", wait, false).await.unwrap(), json!({}));
    crate::wasm_plugins::testing::until(|| h.host.stopped.load(Ordering::SeqCst) == 1).await;
}
