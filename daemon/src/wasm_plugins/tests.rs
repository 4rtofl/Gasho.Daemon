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
    CommandResult, DaemonPluginEntry, DaemonPluginStatusState, DaemonPluginWasm, DaemonToHub, MachineWire,
    PluginComponent, PluginPartKind,
};
use gasho_wasm_host::cache::{self, ComponentCache};
use gasho_wasm_host::core::{AppInfo, Session, ViewContext};
use gasho_wasm_host::watch::{MEMORY_EXCEEDED, TIMED_OUT};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc};

use super::*;
use crate::plugin_host::testing::fake_gh;

mod github_2;
mod parts_2;
mod sessions_2;

/// The tests' component; none (and a note) where it was not built.
fn probe() -> Option<Vec<u8>> {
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
    /// The command.result of both, and what the worktree is used by.
    answer: Mutex<Value>,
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
        let r = serde_json::from_value(self.answer.lock().unwrap().clone()).unwrap();
        Box::pin(async { r })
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
        Vec::new()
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
        Box::pin(async { serde_json::from_value(json!({"ok": false, "error": "no"})).unwrap() })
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
    /// So are the bytes of any other SHA-256: they are the component's too, so that version fails.
    other_gate: Arc<Semaphore>,
    sha: String,
    host: Arc<FakeHost>,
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
    });
    let github = Arc::new(GitHubProxy::new(fake_gh(dir.path())));
    let plugins = WasmPlugins::new(WasmOptions {
        cache_dir: dir.path().join("cache"),
        data_dir: dir.path().join("data"),
        machine: MachineWire {
            id: "m1".into(),
            name: "test".into(),
        },
        send: Arc::new(move |m| {
            let _ = tx.send(m);
        }),
        fetch: {
            let (fetched, gate, other_gate, ours) = (fetched.clone(), gate.clone(), other_gate.clone(), sha.clone());
            Arc::new(move |_id, sha| {
                fetched.fetch_add(1, Ordering::SeqCst);
                let gate = if sha == ours { &gate } else { &other_gate };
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
        dir,
    }
}

/// An entry of a plugin built for the plugin API `api`.
fn entry_for(api: &str, id: &str, sha: &str, permissions: &[&str]) -> DaemonPluginEntry {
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

    /// Waits for `id` to run (compiling may take a while: in CI, many tests compile at once).
    async fn running(&self, id: &str) {
        for _ in 0..4800 {
            match self.state(id) {
                (DaemonPluginStatusState::Running, _) => return,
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
        crate::plugin_host::testing::until(|| self.fetched.load(Ordering::SeqCst) == 1).await;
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
    crate::plugin_host::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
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
    let args = json!({"args": ["issue", "edit", "1"], "repo": "o/r"});
    let r = h.call("probe", "gh-write", args.clone(), false).await.unwrap();
    assert_eq!(r["error"], READ_ONLY);
    assert_eq!(r["forPerson"], true);
    let r = h.call("probe", "gh-write", args, true).await.unwrap();
    assert_eq!(r["stdout"], "issue edit 1 ");
    let r = h.call("probe", "fail", json!({}), false).await.unwrap_err();
    assert_eq!(r, Fail::user("probe: failed"));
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
    crate::plugin_host::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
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
    crate::plugin_host::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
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

// 4rtofl/Gasho.Epic#1652: so is a view closed while it is drawn for the first time.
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
        drawing.await.unwrap();
        h.answers("dropped", json!(["v1"])).await;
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
    crate::plugin_host::testing::until(|| h.state("cached").0 == DaemonPluginStatusState::Off).await;
    crate::util::LOGGED.lock().unwrap().clear();
    h.plugins.update(vec![entry("cached", &h.sha, &[], &[])]);
    h.running("cached").await;
    assert_eq!(h.fetched.load(Ordering::SeqCst), 1);
    let logged = crate::util::LOGGED.lock().unwrap().clone();
    assert!(
        !logged
            .iter()
            .any(|l| l.contains("plugin cached: compiled its component")),
        "{logged:?}"
    );
}

// 完了の条件 11: ui-host.refresh tells the Gasho server (plugin.view.refresh), and invalidate the view.
#[tokio::test(flavor = "multi_thread")]
async fn ui_host_refresh_and_invalidate_are_sent_to_the_gasho_server() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    h.running("probe").await;
    h.call("probe", "refresh", json!({}), false).await.unwrap();
    h.call("probe", "invalidate", json!({"instance": "v9"}), false)
        .await
        .unwrap();
    let mut seen = Vec::new();
    while let Ok(m) = h.sent.try_recv() {
        seen.push(serde_json::to_value(m).unwrap());
    }
    assert!(
        seen.contains(&json!({"type": "plugin.view.refresh", "plugin": "probe"})),
        "{seen:?}"
    );
    assert!(
        seen.contains(&json!({"type": "plugin.view.invalidate", "plugin": "probe", "instance": "v9"})),
        "{seen:?}"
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

#[tokio::test(flavor = "multi_thread")]
async fn shared_values_are_set_through_the_gasho_server_and_hub_has_no_part() {
    let Some(bytes) = probe() else { return };
    let mut h = harness(bytes);
    let mut e = entry("probe", &h.sha, &[], &[]);
    e.shared.insert("k".into(), json!(1));
    h.plugins.update(vec![e]);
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
    crate::plugin_host::testing::until(|| h.state("probe").0 == DaemonPluginStatusState::Failed).await;
    h.plugins.update(vec![entry("probe", &other, &[], &[])]);
    assert_eq!(h.state("probe").0, DaemonPluginStatusState::Failed);
    assert_eq!(h.fetched.load(Ordering::SeqCst), 1);
    h.plugins.update(vec![entry("probe", &other, &[], &["echo"])]);
    crate::plugin_host::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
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
    crate::plugin_host::testing::until(|| h.fetched.load(Ordering::SeqCst) == 1).await;
    h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
    crate::plugin_host::testing::until(|| h.fetched.load(Ordering::SeqCst) == 2).await;
    h.other_gate.add_permits(1);
    // Its start is over once only this test and the start of the new version hold the parts.
    crate::plugin_host::testing::until(|| Arc::strong_count(&h.plugins) == 2).await;
    assert_eq!(h.state("probe"), (DaemonPluginStatusState::Stopped, None));
    h.gate.add_permits(1);
    h.running("probe").await;
    assert_eq!(
        h.call("probe", "info", json!({}), false).await.unwrap()["version"],
        h.sha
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

// ---- plugin API 2.1 (4rtofl/Gasho.Daemon#462) ----

/// `error` of what the probe's method says.
fn error_of(r: &Value) -> &str {
    // Of an exec-error, or of a plugin-error for the person.
    let e = r["error"].as_str().or(r["user"].as_str());
    e.unwrap_or_else(|| panic!("no error: {r}"))
}

// 完了の条件 1 of 4rtofl/Gasho.Daemon#462 and #474: the components built for plugin API 2.0, 2.1 and 2.2 run, and draw
// their views with the parts they were built with; one for 2.3 is not taken.
#[tokio::test(flavor = "multi_thread")]
async fn components_for_2_0_to_2_2_run_and_one_for_2_3_is_not_taken() {
    for api in ["2.0", "2.1", "2.2"] {
        assert!(runs_component(&entry_for(api, "p", "00", &[])), "{api}");
    }
    assert!(!runs_component(&entry_for("2.3", "p", "00", &[])));
    let (Some(first), Some(second), Some(third)) = (probe_2_0(), probe_2_1(), probe()) else {
        return;
    };
    assert_ne!(cache::sha256_hex(&first), cache::sha256_hex(&second));
    for (api, bytes, revision) in [("2.0", first, 1), ("2.1", second, 1), ("2.2", third, 2)] {
        let h = harness(bytes);
        h.plugins.update(vec![entry_for(api, "probe", &h.sha, &[])]);
        h.running("probe").await;
        let r = h.call("probe", "echo", json!({"a": 1}), false).await.unwrap();
        assert_eq!(r["params"], json!({"a": 1}), "{api}");
        let info = h.call("probe", "info", json!({}), false).await.unwrap();
        assert_eq!(info["api"], "2.2", "{api}");
        let t = h.plugins.render("probe", "v".into(), h.view("ok")).await.unwrap();
        assert_eq!(t.revision, revision, "{api}");
        let t = h
            .plugins
            .contributions("probe", "none".into(), None, None, 2)
            .await
            .unwrap();
        assert_eq!((t.revision, &t.tree["nodes"]), (revision, &json!([])), "{api}");
        h.plugins.stop_all().await;
    }
}

// 完了の条件 2: for a plugin of 2.1, gh is not run without github.read and github.write; for one of 2.0, as before.
#[tokio::test(flavor = "multi_thread")]
async fn gh_needs_its_permissions_from_2_1_on() {
    let args = json!({"args": ["issue", "edit", "1"], "repo": "o/r"});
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
            let r = h.call(id, "gh-read", args.clone(), true).await.unwrap();
            assert_eq!(error_of(&r), no_read);
            assert_eq!(r["forPerson"], true);
            let r = h.call(id, "attachment", json!({"url": url}), true).await.unwrap();
            assert_eq!(error_of(&r), no_read);
        }
        for id in ["none", "reads"] {
            let r = h.call(id, "gh-write", args.clone(), true).await.unwrap();
            assert_eq!(error_of(&r), no_write);
        }
        let r = h.call("reads", "gh-read", args.clone(), false).await.unwrap();
        assert_eq!(r["stdout"], "issue edit 1 ");
        // Past the permission: a URL that is not one of an attachment is refused, with nobody asked.
        let elsewhere = json!({"url": "https://example.com/a.png"});
        let r = h.call("reads", "attachment", elsewhere, false).await.unwrap();
        assert_eq!(error_of(&r), attachments::NOT_AN_ATTACHMENT);
        let r = h.call("writes", "gh-write", args.clone(), false).await.unwrap();
        assert_eq!(error_of(&r), READ_ONLY);
        let r = h.call("writes", "gh-write", args.clone(), true).await.unwrap();
        assert_eq!(r["stdout"], "issue edit 1 ");
    }
    let Some(bytes) = probe_2_0() else { return };
    let h = harness(bytes);
    h.plugins.update(vec![entry_for("2.0", "probe", &h.sha, &[])]);
    h.running("probe").await;
    for method in ["gh-read", "gh-write"] {
        let r = h.call("probe", method, args.clone(), true).await.unwrap();
        assert_eq!(r["stdout"], "issue edit 1 ", "{method}");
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
    crate::plugin_host::testing::until(|| h.host.stopped.load(Ordering::SeqCst) == 1).await;
}
