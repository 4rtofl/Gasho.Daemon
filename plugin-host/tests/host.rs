// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-plugin-host as gasho-hub runs it: the built binary, with a Unix socket at fd 3, spoken to in lines of JSON
// (HubToPluginHost, PluginHostToHub), with the tests' hub part (plugin-host/probe, built for wasm32-wasip3 by CI and
// named by GASHO_HUB_PROBE). Without it the tests pass, saying so; in CI it is there (CI is set), and they fail without
// it.
#![cfg(unix)]

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use gasho_wasm_host::redraws::GATHER;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf, pipe};

/// What gasho-wasm-host says of code that ran too long (watch.rs).
const TIMED_OUT: &str = gasho_wasm_host::watch::TIMED_OUT;

/// The longest line gasho-hub reads from gasho-plugin-host, which it ends at a longer one (MaxLine of its
/// go/internal/pluginhost).
const HUB_MAX_LINE: usize = 8 << 20;

/// What gasho-plugin-host says of an answer too large to send (send.rs).
const ANSWER_TOO_LARGE: &str = "答えが大きすぎます（JSON にして 8MB まで）。";

/// What gasho-plugin-host says of what a part gives an import, when it is too large (imports.rs).
const GIVEN_TOO_MUCH: &str = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
const SHARED_TOO_LARGE: &str = "値が大きすぎます（64KB まで）。";

/// What gasho-plugin-host says of a view that is not there (parts.rs).
const NO_VIEW: &str = "この view はありません。開き直してください。";

/// What gasho-plugin-host says, and ends, when fd 3 is not open, or is not a Unix socket (main.rs).
const FD_3_NOT_OPEN: &str = "fd 3 is not open";
const FD_3_NOT_A_SOCKET: &str = "fd 3 is not a Unix socket";

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// A component of the tests, by the variable that names it; none (and a note) where it was not built.
fn component(var: &str) -> Option<Vec<u8>> {
    match std::env::var(var) {
        Ok(p) => Some(std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))),
        Err(_) => {
            assert!(
                std::env::var_os("CI").is_none(),
                "CI builds the probe: {var} is missing"
            );
            eprintln!("no {var}: the component is not run (plugin-host/README.md)");
            None
        }
    }
}

fn probe() -> Option<Vec<u8>> {
    component("GASHO_HUB_PROBE")
}

/// The same built against plugin API 2.1's WIT: its views are of revision 1 of the parts.
fn probe_2_1() -> Option<Vec<u8>> {
    component("GASHO_HUB_PROBE_2_1")
}

/// The same component with other bytes (a custom section at its end), so another SHA-256: another version.
fn other_version(bytes: &[u8], tag: &str) -> Vec<u8> {
    let name = b"gasho-test";
    let mut payload = vec![name.len() as u8];
    payload.extend_from_slice(name);
    payload.extend_from_slice(tag.as_bytes());
    assert!(payload.len() < 128);
    let mut out = bytes.to_vec();
    out.push(0);
    out.push(payload.len() as u8);
    out.extend_from_slice(&payload);
    out
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

struct Host {
    child: tokio::process::Child,
    lines: Lines<BufReader<OwnedReadHalf>>,
    writer: Option<OwnedWriteHalf>,
    /// Messages read and not taken yet.
    kept: Vec<Value>,
    /// The last plugin.status.
    status: Vec<Value>,
    dir: tempfile::TempDir,
    next: u64,
}

/// gasho-plugin-host, started as gasho-hub starts it: its first message (hello) is read already.
async fn start() -> Host {
    start_logging(Stdio::inherit()).await
}

/// The same, with its log in `log`.
async fn start_logging(log: Stdio) -> Host {
    let dir = tempfile::tempdir().unwrap();
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    let fd = theirs.as_raw_fd();
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_gasho-plugin-host"));
    cmd.arg("--cache-dir")
        .arg(dir.path().join("cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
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
    let (r, w) = tokio::net::UnixStream::from_std(ours).unwrap().into_split();
    let mut h = Host {
        child,
        lines: BufReader::new(r).lines(),
        writer: Some(w),
        kept: Vec::new(),
        status: Vec::new(),
        dir,
        next: 0,
    };
    let hello = h.take(|m| m["type"] == "hello", Duration::from_secs(10)).await;
    assert_eq!(hello["api"], "2.3");
    assert!(hello["version"].as_str().is_some_and(|v| !v.is_empty()));
    h
}

impl Host {
    async fn send(&mut self, m: Value) {
        let mut line = m.to_string();
        line.push('\n');
        self.writer.as_mut().unwrap().write_all(line.as_bytes()).await.unwrap();
    }

    /// The first message that `want` takes (kept ones first), within `wait`.
    async fn take(&mut self, want: impl Fn(&Value) -> bool, wait: Duration) -> Value {
        if let Some(i) = self.kept.iter().position(&want) {
            return self.kept.remove(i);
        }
        let until = Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = match tokio::time::timeout(left, self.lines.next_line()).await {
                Ok(Ok(Some(l))) => l,
                Ok(r) => panic!("gasho-plugin-host closed the socket: {r:?}"),
                Err(_) => panic!("no such message within {wait:?}; kept: {:?}", self.kept),
            };
            assert!(line.len() < HUB_MAX_LINE, "gasho-hub ends it at a line this long");
            let m: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
            if m["type"] == "plugin.status" {
                self.status = m["plugins"].as_array().cloned().unwrap_or_default();
            }
            if want(&m) {
                return m;
            }
            if m["type"] != "plugin.status" {
                self.kept.push(m);
            }
        }
    }

    fn state_of(&self, id: &str) -> Option<Value> {
        self.status.iter().find(|s| s["id"] == id).cloned()
    }

    /// Waits for plugin.status to say `id` is in `state` (compiling may take a while).
    async fn state(&mut self, id: &str, state: &str) -> Value {
        if let Some(s) = self.state_of(id).filter(|s| s["state"] == state) {
            return s;
        }
        let (id2, state2) = (id.to_string(), state.to_string());
        let m = self
            .take(
                move |m| {
                    m["type"] == "plugin.status"
                        && m["plugins"].as_array().is_some_and(|a| {
                            a.iter()
                                .any(|s| s["id"] == id2.as_str() && s["state"] == state2.as_str())
                        })
                },
                Duration::from_secs(120),
            )
            .await;
        m["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .unwrap()
            .clone()
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn data_dir(&self, id: &str) -> PathBuf {
        self.dir.path().join("data").join(id)
    }

    /// plugin.start of `bytes` as plugin `id`, version `version`.
    async fn start_plugin(&mut self, id: &str, version: &str, bytes: &[u8], settings: Value) -> String {
        self.start_plugin_for("2.0", id, version, bytes, settings).await
    }

    /// The same, of a plugin built for the plugin API `api`.
    async fn start_plugin_for(&mut self, api: &str, id: &str, version: &str, bytes: &[u8], settings: Value) -> String {
        let sha = sha256(bytes);
        let path = self.file(&format!("{id}-{}.wasm", &sha[..12]), bytes);
        let data = self.data_dir(id);
        self.send(json!({
            "type": "plugin.start", "plugin": id, "version": version, "api": api, "sha256": sha,
            "path": path, "dataDir": data, "settings": settings, "shared": {"k": 1},
        }))
        .await;
        sha
    }

    /// plugin.start of "probe", kept starting: its component's file is a pipe, returned once gasho-plugin-host (which has
    /// taken `start` by then) has opened it. `start`: the version, the settings and the shared values.
    async fn start_held(&mut self, bytes: &[u8], start: &Value) -> pipe::Sender {
        let path = self.held_path();
        let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: a path that ends with a NUL, which mkfifo only reads.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        self.send_held(bytes, start).await;
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            match pipe::OpenOptions::new().open_sender(&path) {
                Ok(p) => return p,
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {}
                Err(e) => panic!("{}: {e}", path.display()),
            }
            assert!(Instant::now() < until, "the component was not opened");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn held_path(&self) -> PathBuf {
        self.dir.path().join("held.wasm")
    }

    /// plugin.start of the component `start_held` keeps.
    async fn send_held(&mut self, bytes: &[u8], start: &Value) {
        let mut m = json!({
            "type": "plugin.start", "plugin": "probe", "api": "2.0", "sha256": sha256(bytes),
            "path": self.held_path(), "dataDir": self.data_dir("probe"),
        });
        for (k, v) in start.as_object().unwrap() {
            m[k] = v.clone();
        }
        self.send(m).await;
    }

    /// Gives gasho-plugin-host the component `start_held` keeps, once it has taken every message sent before.
    async fn let_run(&mut self, mut held: pipe::Sender, bytes: &[u8]) {
        // Messages are taken in the order they came: the answer (it does not run yet) says those before were taken.
        assert!(self.call("probe", "info", json!({})).await.is_err());
        held.write_all(bytes).await.unwrap();
        drop(held);
        self.state("probe", "running").await;
    }

    /// What lifecycle.changed told "probe", in order, until now: a shared value set here is told after all of it.
    async fn told(&mut self) -> Vec<Value> {
        self.send(json!({"type": "plugin.shared", "plugin": "probe", "key": "last", "value": true}))
            .await;
        for _ in 0..200 {
            let told = self.call("probe", "changed", json!({})).await.unwrap();
            let told = told.as_array().unwrap();
            if let Some(i) = told.iter().position(|t| t == &json!({"what": "shared", "key": "last"})) {
                return told[..i].to_vec();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the part was not told of the last change");
    }

    async fn daemons(&mut self) {
        self.send(json!({
            "type": "daemons",
            "machines": [
                {"id": "m1", "name": "one", "online": true, "plugins": {"probe": "1.0.0"}},
                {"id": "m2", "name": "two", "online": false, "plugins": {}},
            ],
            "sessions": [
                {"machine": "m1", "sessionId": "s1", "cwd": "/w/a", "status": "idle", "managed": true},
                {"machine": "m2", "sessionId": "s2", "agent": "codex", "cwd": "/w/b", "status": "busy"},
            ],
            "worktrees": [{"machine": "m1", "path": "/w/a", "branch": "main", "sessions": ["s1"]}],
        }))
        .await;
    }

    fn request_id(&mut self) -> String {
        self.next += 1;
        format!("r{}", self.next)
    }

    /// Sends plugin.request, and gives its requestId.
    async fn ask(&mut self, plugin: &str, method: &str, params: Value, timeout_ms: u64, more: Value) -> String {
        let id = self.request_id();
        let mut m = json!({
            "type": "plugin.request", "requestId": id, "plugin": plugin, "method": method, "params": params,
            "timeoutMs": timeout_ms, "caller": "app",
        });
        for (k, v) in more.as_object().cloned().unwrap_or_default() {
            m[k] = v;
        }
        self.send(m).await;
        id
    }

    async fn answer(&mut self, id: &str, wait: Duration) -> Result<Value, String> {
        let id = id.to_string();
        let r = self
            .take(
                move |m| m["type"] == "plugin.response" && m["requestId"] == id.as_str(),
                wait,
            )
            .await;
        match r.get("error").and_then(Value::as_str) {
            Some(e) => Err(e.to_string()),
            None => Ok(r.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    async fn call(&mut self, plugin: &str, method: &str, params: Value) -> Result<Value, String> {
        let id = self.ask(plugin, method, params, 15_000, json!({})).await;
        self.answer(&id, Duration::from_secs(20)).await
    }

    /// Waits until the method `method` of "probe" answers `want`.
    async fn answers(&mut self, method: &str, want: Value) {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.call("probe", method, json!({})).await.unwrap();
            if last == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{method} answers {last}, not {want}");
    }

    /// Sends plugin.view.event to the view `instance` of "probe", and gives its requestId.
    async fn event(&mut self, instance: &str, action: &str) -> String {
        let id = self.request_id();
        self.send(json!({
            "type": "plugin.view.event", "requestId": id, "plugin": "probe", "instance": instance,
            "event": {"action": action, "key": "k", "value": {"tag": "none"}},
        }))
        .await;
        id
    }

    /// What was sent of the type `kind` and not taken, up to now: read as the answer to a call that comes after it.
    async fn sent(&mut self, kind: &str) -> Vec<Value> {
        self.call("probe", "inits", json!({})).await.unwrap();
        let (sent, kept) = self.kept.drain(..).partition(|m| m["type"] == kind);
        self.kept = kept;
        sent
    }

    /// The answer to plugin.view.render or plugin.view.event.
    async fn view_answer(&mut self, id: &str) -> Value {
        self.take(|m| m["requestId"] == id, Duration::from_secs(10)).await
    }
}

/// A probe that runs, as plugin "probe" (with `daemons` told first).
async fn running_probe(bytes: &[u8]) -> (Host, String) {
    let mut h = start().await;
    h.daemons().await;
    let sha = h.start_plugin("probe", "1.0.0", bytes, json!({"mode": "a"})).await;
    let st = h.state("probe", "running").await;
    assert_eq!(st["sha256"], sha.as_str());
    (h, sha)
}

// 完了の条件 1: given a hub.wasm, gasho-plugin-host calls lifecycle.init and run, and says it runs over the socket.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_part_is_started_with_init_and_run_and_said_running() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    assert_eq!(h.call("probe", "inits", json!({})).await.unwrap(), 1);
    // run is a task of its own beside the calls: it has begun, once, soon after.
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let runs = h.call("probe", "runs", json!({})).await.unwrap();
        if runs == 1 {
            break;
        }
        assert_eq!(runs, 0, "run began more than once");
        assert!(Instant::now() < until, "run was not called");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The compiled code it loads is in a folder only this user can enter (its files are run as native code).
    assert_eq!(mode(&h.dir.path().join("cache")), 0o700);
    let info = h.call("probe", "info", json!({})).await.unwrap();
    assert_eq!(info["id"], "probe");
    assert_eq!(info["version"], "1.0.0");
    assert_eq!(info["api"], gasho_wasm_host::API);
    assert_eq!(info["settings"], json!({"mode": "a"}));
    let data = h.data_dir("probe");
    assert_eq!(info["dataDir"], json!(data.to_string_lossy()));
    assert_eq!(mode(&data), 0o700);

    // Settings and shared values that change are told (lifecycle.changed) and read anew.
    h.send(json!({"type": "plugin.settings", "plugin": "probe", "settings": {"mode": "b"}}))
        .await;
    h.send(json!({"type": "plugin.shared", "plugin": "probe", "key": "k", "value": 2}))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        h.call("probe", "info", json!({})).await.unwrap()["settings"],
        json!({"mode": "b"})
    );
    assert_eq!(
        h.call("probe", "shared-get", json!({"key": "k"})).await.unwrap()["value"],
        2
    );
    let changed = h.call("probe", "changed", json!({})).await.unwrap();
    assert!(
        changed
            .as_array()
            .unwrap()
            .contains(&json!({"what": "settings", "key": null}))
    );
    assert!(
        changed
            .as_array()
            .unwrap()
            .contains(&json!({"what": "shared", "key": "k"}))
    );

    // A component whose bytes are not those of its SHA-256 does not run: failed, with why.
    let path = h.file("bad.wasm", b"not this one");
    let data = h.data_dir("bad");
    h.send(json!({
        "type": "plugin.start", "plugin": "bad", "version": "1.0.0", "api": "2.0", "sha256": sha256(&bytes),
        "path": path, "dataDir": data, "settings": {}, "shared": {},
    }))
    .await;
    let st = h.state("bad", "failed").await;
    assert!(st["error"].as_str().is_some_and(|e| !e.is_empty()));
    // So does one for a plugin API it does not serve.
    let path = h.file("new.wasm", &bytes);
    let data = h.data_dir("new");
    h.send(json!({
        "type": "plugin.start", "plugin": "new", "version": "1.0.0", "api": "2.99", "sha256": sha256(&bytes),
        "path": path, "dataDir": data, "settings": {}, "shared": {},
    }))
    .await;
    h.state("new", "failed").await;

    // plugin.stop ends it; it is no longer listed.
    h.send(json!({"type": "plugin.stop", "plugin": "probe"})).await;
    h.take(
        |m| m["type"] == "plugin.status" && !m["plugins"].as_array().unwrap().iter().any(|s| s["id"] == "probe"),
        Duration::from_secs(10),
    )
    .await;
    assert!(h.call("probe", "info", json!({})).await.is_err());
}

// 完了の条件 1 to 3 of 4rtofl/Gasho.Daemon#561, for the hub parts: those of plugin API 2.2 and 2.3 run and draw (the
// same component: 2.3 did not change the WIT), and one of 2.4 does not, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn hub_parts_for_2_2_and_2_3_run_and_one_for_2_4_does_not() {
    let Some(bytes) = probe() else { return };
    for api in ["2.2", "2.3"] {
        let mut h = start().await;
        h.daemons().await;
        h.start_plugin_for(api, "probe", "1.0.0", &bytes, json!({})).await;
        h.state("probe", "running").await;
        let info = h.call("probe", "info", json!({})).await.unwrap();
        assert_eq!(info["api"], "2.3", "{api}");
        let t = h.draw("v", &page("ok", 2)).await;
        assert_eq!((&t["revision"], t.get("error")), (&json!(2), None), "{api}: {t}");
    }
    let mut h = start().await;
    h.start_plugin_for("2.4", "probe", "1.0.0", &bytes, json!({})).await;
    let st = h.state("probe", "failed").await;
    let why = "この gasho-plugin-host は plugin API 2.4 の hub part を動かせません（2.3 まで）。";
    assert_eq!(st["error"], why);
}

// 完了の条件 2: a call of a method over the socket goes to methods.call, is answered, and past timeoutMs is answered
// with a time-out.
#[tokio::test(flavor = "multi_thread")]
async fn methods_are_called_with_the_caller_and_answered_within_their_time() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let id = h
        .ask(
            "probe",
            "echo",
            json!({"a": 1}),
            15_000,
            json!({"caller": "app", "write": true}),
        )
        .await;
    let echo = h.answer(&id, Duration::from_secs(20)).await.unwrap();
    assert_eq!(echo["params"], json!({"a": 1}));
    assert_eq!(
        (echo["caller"].clone(), echo["kind"].clone()),
        (json!("app"), json!("write"))
    );
    assert_eq!(echo["machine"], Value::Null);
    assert_eq!(h.call("probe", "echo", json!({})).await.unwrap()["kind"], "read");
    assert_eq!(h.call("probe", "fail", json!({})).await, Err("probe: failed".into()));

    // Past timeoutMs: an error, at once, while the call goes on in the part.
    let started = Instant::now();
    let id = h.ask("probe", "sleep", json!({"ms": 5000}), 1000, json!({})).await;
    assert_eq!(h.answer(&id, Duration::from_secs(4)).await, Err(TIMED_OUT.into()));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    // Code that runs past it is stopped (at the least time a call may run, 5 s), and the part starts again.
    let id = h.ask("probe", "spin", json!({}), 5000, json!({})).await;
    assert_eq!(h.answer(&id, Duration::from_secs(15)).await, Err(TIMED_OUT.into()));
    h.state("probe", "failed").await;
    h.state("probe", "running").await;
    assert_eq!(h.call("probe", "inits", json!({})).await.unwrap(), 1);
}

// 完了の条件 3: daemons.call of the hub part asks gasho-hub over the socket, and gives the part its answer.
#[tokio::test(flavor = "multi_thread")]
async fn daemons_call_goes_to_gasho_hub_and_its_answer_back() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let id = h
        .ask(
            "probe",
            "daemons-call",
            json!({"machine": "m1", "method": "meaning", "params": {"w": 1}}),
            15_000,
            json!({}),
        )
        .await;
    let call = h.take(|m| m["type"] == "daemons.call", Duration::from_secs(10)).await;
    assert_eq!(
        (
            call["plugin"].clone(),
            call["machine"].clone(),
            call["method"].clone(),
            call["params"].clone()
        ),
        (json!("probe"), json!("m1"), json!("meaning"), json!({"w": 1}))
    );
    let rid = call["requestId"].clone();
    h.send(json!({"type": "daemons.result", "requestId": rid, "result": {"ok": true}}))
        .await;
    assert_eq!(
        h.answer(&id, Duration::from_secs(10)).await.unwrap(),
        json!({"result": {"ok": true}})
    );

    // An error of gasho-hub is the part's user error.
    let id = h
        .ask(
            "probe",
            "daemons-call",
            json!({"machine": "m2", "method": "meaning"}),
            15_000,
            json!({}),
        )
        .await;
    let call = h.take(|m| m["type"] == "daemons.call", Duration::from_secs(10)).await;
    let rid = call["requestId"].clone();
    h.send(json!({"type": "daemons.result", "requestId": rid, "error": "つながっていません。"}))
        .await;
    assert_eq!(
        h.answer(&id, Duration::from_secs(10)).await.unwrap(),
        json!({"user": "つながっていません。"})
    );

    // daemons.all, sessions and worktrees are what gasho-hub told, each for this plugin.
    let d = h.call("probe", "daemons", json!({})).await.unwrap();
    assert_eq!(
        d["all"],
        json!([
            {"id": "m1", "name": "one", "online": true, "pluginVersion": "1.0.0"},
            {"id": "m2", "name": "two", "online": false, "pluginVersion": null},
        ])
    );
    assert_eq!(
        d["sessions"],
        json!([
            {"id": "s1", "machine": "m1", "cwd": "/w/a", "status": "idle", "agent": "claude", "profile": null},
            {"id": "s2", "machine": "m2", "cwd": "/w/b", "status": "busy", "agent": "codex", "profile": null},
        ])
    );
    assert_eq!(
        d["worktrees"],
        json!([{"machine": "m1", "path": "/w/a", "branch": "main", "sessions": ["s1"]}])
    );
    h.send(json!({"type": "daemons", "machines": [], "sessions": [], "worktrees": []}))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let changed = h.call("probe", "changed", json!({})).await.unwrap();
    for what in ["machines", "sessions", "worktrees"] {
        assert!(
            changed
                .as_array()
                .unwrap()
                .contains(&json!({"what": what, "key": null})),
            "{changed}"
        );
    }
    assert_eq!(h.call("probe", "daemons", json!({})).await.unwrap()["all"], json!([]));
}

// A working server may be newer than gasho-plugin-host: what it says of its agents and sessions that is not known here
// leaves the message whole, reaches the part as it came, and a change of it is told.
#[tokio::test(flavor = "multi_thread")]
async fn values_of_a_newer_working_server_reach_the_part_as_they_came() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let daemons = |agent: &str| {
        json!({
            "type": "daemons",
            "machines": [{
                "id": "m1", "name": "one", "online": true, "plugins": {"probe": "1.0.0"},
                "agents": [{
                    "id": agent, "status": "resting", "canLaunch": true, "operations": ["model", "juggle"], "models": [],
                }],
                "profiles": ["chat", "poem"],
            }],
            "sessions": [
                {"machine": "m1", "sessionId": "s1", "agent": agent, "cwd": "/w/a", "status": "dreaming", "profile": "poem"},
            ],
            "worktrees": [{"machine": "m1", "path": "/w/a", "sessions": ["s1"]}],
        })
    };
    h.send(daemons("newer")).await;
    // A status the WIT does not name is "unknown" there.
    let session = |agent: &str| {
        json!([{
            "id": "s1", "machine": "m1", "cwd": "/w/a", "status": "unknown", "agent": agent, "profile": "poem",
        }])
    };
    let mut said = Value::Null;
    for _ in 0..200 {
        said = h.call("probe", "daemons", json!({})).await.unwrap();
        if said["sessions"] == session("newer") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(said["sessions"], session("newer"));
    assert_eq!(said["all"][0]["id"], "m1");
    assert_eq!(said["worktrees"][0]["path"], "/w/a");

    let told = |v: &Value| {
        let all = v.as_array().unwrap();
        ["machines", "sessions"].map(|w| all.iter().filter(|c| c["what"] == w).count())
    };
    let before = told(&h.call("probe", "changed", json!({})).await.unwrap());
    h.send(daemons("newest")).await;
    for _ in 0..200 {
        let now = told(&h.call("probe", "changed", json!({})).await.unwrap());
        if now.iter().zip(&before).all(|(now, was)| now > was) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the part was not told that an agent changed");
}

// 完了の条件 1 and 6 of 4rtofl/Gasho.Daemon#475: what plugin API 2.2 added to a session and to a working server, and
// what a Gasho server that does not send it leaves.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_part_reads_what_2_2_added_to_sessions_and_working_servers() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    h.send(json!({
        "type": "daemons",
        "machines": [
            {
                "id": "m1", "name": "one", "online": true, "plugins": {},
                "agents": [
                    {
                        "id": "codex", "status": "available", "canLaunch": true, "operations": ["model", "juggle"],
                        "models": [
                            {"id": "gpt-a", "name": "GPT A", "efforts": ["low", "high"], "defaultEffort": "low"},
                            {"id": "gpt-b", "name": "GPT B", "efforts": []},
                        ],
                    },
                    {"id": "newer", "status": "resting", "canLaunch": false, "operations": [], "models": []},
                ],
                "profiles": ["chat", "poem"],
            },
            {"id": "m2", "name": "two", "online": true, "plugins": {}},
        ],
        "sessions": [
            {
                "machine": "m1", "sessionId": "s1", "cwd": "/w", "status": "busy", "title": "表を直す",
                "startedAt": 1000, "lastActivityAt": 2000, "pendingInputs": 3, "background": 2,
                "awaiting": "CI の結果", "previousSessionIds": ["s-old"], "model": "Opus 5.5",
            },
            {"machine": "m2", "sessionId": "s2", "cwd": "/w", "status": "idle"},
        ],
        "worktrees": [],
    }))
    .await;
    // Taken before the calls: messages are taken in the order they came.
    let machines = h.call("probe", "machines", json!({})).await.unwrap();
    assert_eq!(
        machines,
        json!([
            {
                "id": "m1",
                "agents": [
                    {
                        "id": "codex", "status": "available", "canLaunch": true, "operations": ["model", "juggle"],
                        "models": [
                            {"id": "gpt-a", "name": "GPT A", "efforts": ["low", "high"], "defaultEffort": "low"},
                            {"id": "gpt-b", "name": "GPT B", "efforts": [], "defaultEffort": null},
                        ],
                    },
                    {"id": "newer", "status": "resting", "canLaunch": false, "operations": [], "models": []},
                ],
                "profiles": ["chat", "poem"],
            },
            {"id": "m2", "agents": [], "profiles": []},
        ])
    );
    let sessions = h.call("probe", "sessions-more", json!({})).await.unwrap();
    assert_eq!(
        sessions,
        json!([
            {
                "id": "s1", "status": "busy", "title": "表を直す", "startedAt": 1000, "lastActivityAt": 2000,
                "pendingInputs": 3, "background": 2, "awaiting": "CI の結果", "previousIds": ["s-old"],
                "model": "Opus 5.5",
            },
            {
                "id": "s2", "status": "idle", "title": null, "startedAt": null, "lastActivityAt": null,
                "pendingInputs": 0, "background": 0, "awaiting": null, "previousIds": [], "model": null,
            },
        ])
    );
}

// 7: the words for the operations log and the time to wait go with the call; past it, the call fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_of_a_daemon_part_has_its_summary_and_its_own_time() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let call = json!({
        "machine": "m1", "method": "relabel", "params": {"n": 17}, "summary": "#17 のラベルを変える", "timeoutMs": 700,
    });
    let id = h
        .ask("probe", "daemons-call-with", call.clone(), 15_000, json!({}))
        .await;
    let asked = h.take(|m| m["type"] == "daemons.call", Duration::from_secs(10)).await;
    assert_eq!(
        (
            &asked["method"],
            &asked["params"],
            &asked["summary"],
            &asked["timeoutMs"]
        ),
        (
            &json!("relabel"),
            &json!({"n": 17}),
            &json!("#17 のラベルを変える"),
            &json!(700)
        )
    );
    h.send(json!({"type": "daemons.result", "requestId": asked["requestId"], "result": 1}))
        .await;
    assert_eq!(
        h.answer(&id, Duration::from_secs(10)).await.unwrap(),
        json!({"result": 1})
    );

    // Not answered.
    let began = Instant::now();
    let r = h.call("probe", "daemons-call-with", call).await.unwrap();
    assert!(r["user"].is_string(), "{r}");
    assert!(began.elapsed() >= Duration::from_millis(700));

    // With no options set, as daemons.call.
    let call = json!({"machine": "m1", "method": "relabel"});
    h.ask("probe", "daemons-call-with", call, 15_000, json!({})).await;
    let asked = h
        .take(
            |m| m["type"] == "daemons.call" && m["params"] == Value::Null,
            Duration::from_secs(10),
        )
        .await;
    assert!(
        asked.get("summary").is_none() && asked.get("timeoutMs").is_none(),
        "{asked}"
    );
}

// 8: a setting is set by gasho-hub, which says why it was not kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_part_sets_its_settings_through_gasho_hub() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let p = json!({"key": "words", "value": ["a", "b"]});
    let id = h.ask("probe", "set-setting", p.clone(), 15_000, json!({})).await;
    let set = |m: &Value| m["type"] == "plugin.setting.set";
    let m = h.take(set, Duration::from_secs(10)).await;
    assert_eq!(
        (&m["plugin"], &m["key"], &m["value"]),
        (&json!("probe"), &json!("words"), &json!(["a", "b"]))
    );
    h.send(json!({"type": "plugin.setting.result", "requestId": m["requestId"]}))
        .await;
    assert_eq!(h.answer(&id, Duration::from_secs(10)).await.unwrap(), json!({}));

    let id = h.ask("probe", "set-setting", p, 15_000, json!({})).await;
    let m = h.take(set, Duration::from_secs(10)).await;
    h.send(json!({"type": "plugin.setting.result", "requestId": m["requestId"], "error": "長すぎます。"}))
        .await;
    assert_eq!(
        h.answer(&id, Duration::from_secs(10)).await.unwrap(),
        json!({"user": "長すぎます。"})
    );
}

// 完了の条件 4: the hub part cannot open files outside its data-dir, read the environment, connect to the network, or
// run commands.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_part_has_only_its_data_dir_and_no_environment_network_or_commands() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let inside = h.data_dir("probe").join("note.txt");
    let w = h
        .call("probe", "write", json!({"path": inside, "text": "hi"}))
        .await
        .unwrap();
    assert_eq!(w["text"], "hi");
    let outside = h.dir.path().join("secret.txt");
    std::fs::write(&outside, "secret").unwrap();
    let r = h.call("probe", "read", json!({"path": outside})).await.unwrap();
    assert!(r["error"].is_string(), "{r}");
    let r = h.call("probe", "read", json!({"path": "/etc/passwd"})).await.unwrap();
    assert!(r["error"].is_string(), "{r}");
    let r = h
        .call(
            "probe",
            "write",
            json!({"path": h.data_dir("probe").join("../x.txt"), "text": "x"}),
        )
        .await
        .unwrap();
    assert!(r["error"].is_string(), "{r}");
    assert!(!h.dir.path().join("data/x.txt").exists());

    let env = h.call("probe", "env", json!({})).await.unwrap();
    assert_eq!(env["vars"], json!([]));

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let c = h.call("probe", "connect", json!({"addr": addr})).await.unwrap();
    assert!(c["error"].is_string(), "{c}");
    let l = h.call("probe", "lookup", json!({"host": "localhost"})).await.unwrap();
    assert!(l["error"].is_string(), "{l}");

    // Commands and gh are not given at all: a component that imports them (a daemon part) does not start.
    if let Some(daemon) = component("GASHO_WASM_PROBE") {
        h.start_plugin("daemon-part", "1.0.0", &daemon, json!({})).await;
        let st = h.state("daemon-part", "failed").await;
        assert!(st["error"].as_str().is_some_and(|e| !e.is_empty()));
    }
}

// 完了の条件 5: a hub part that fails or never ends leaves gasho-plugin-host and its other plugins running.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_fails_or_never_ends_leaves_the_others_running() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    h.start_plugin("other", "1.0.0", &bytes, json!({})).await;
    h.state("other", "running").await;

    let spin = h.ask("probe", "spin", json!({}), 5000, json!({})).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    // The other answers while the probe spins.
    let echo = h.ask("other", "echo", json!({"b": 1}), 15_000, json!({})).await;
    assert_eq!(
        h.answer(&echo, Duration::from_secs(3)).await.unwrap()["params"],
        json!({"b": 1})
    );
    assert_eq!(h.answer(&spin, Duration::from_secs(15)).await, Err(TIMED_OUT.into()));
    h.state("probe", "failed").await;
    h.state("probe", "running").await;

    // A part that traps fails with why, starts again later; the other goes on.
    assert!(h.call("probe", "panic", json!({})).await.is_err());
    assert_eq!(h.call("other", "echo", json!({})).await.unwrap()["caller"], "app");
    h.state("probe", "failed").await;
    h.state("probe", "running").await;
    assert_eq!(h.call("probe", "inits", json!({})).await.unwrap(), 1);
    assert!(h.child.try_wait().unwrap().is_none());
}

// 完了の条件 6 (gasho-plugin-host's end): a call from the daemon part (hub.call, which gasho-hub passes on) reaches the
// hub part's methods with the caller "daemon" and its working server, and the session it names.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_from_a_daemon_part_reaches_the_methods_with_its_working_server() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let id = h
        .ask(
            "probe",
            "echo",
            json!({"x": 1}),
            15_000,
            json!({"caller": "daemon", "machine": "m1", "sessionId": "s1"}),
        )
        .await;
    let echo = h.answer(&id, Duration::from_secs(20)).await.unwrap();
    assert_eq!(echo["caller"], "daemon");
    assert_eq!(echo["machine"], "m1");
    assert_eq!(echo["session"]["id"], "s1");
    assert_eq!(echo["session"]["cwd"], "/w/a");
}

// A new version starts beside the one that runs and takes the calls once it runs; the old one answers those it took.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_takes_the_calls_and_the_old_one_answers_its_own() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let slow = h.ask("probe", "sleep", json!({"ms": 4000}), 30_000, json!({})).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let v2 = other_version(&bytes, "2");
    let sha2 = h.start_plugin("probe", "2.0.0", &v2, json!({})).await;
    let st = h
        .take(
            {
                let sha2 = sha2.clone();
                move |m| {
                    m["type"] == "plugin.status"
                        && m["plugins"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|s| s["id"] == "probe" && s["state"] == "running" && s["sha256"] == sha2.as_str())
                }
            },
            Duration::from_secs(120),
        )
        .await;
    assert!(st["plugins"].is_array());
    assert_eq!(h.call("probe", "info", json!({})).await.unwrap()["version"], "2.0.0");
    assert_eq!(
        h.answer(&slow, Duration::from_secs(10)).await.unwrap(),
        json!({"slept": 4000})
    );
}

// 4rtofl/Gasho.Epic#1652: when the version that runs is asked for again while a new one starts, it goes on running, with
// what it was given last, and the new one is stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_taken_back_while_it_started_does_not_run() {
    let Some(bytes) = probe() else { return };
    let (mut h, sha) = running_probe(&bytes).await;
    let v2 = other_version(&bytes, "2");
    // Compiled before: one that is not is not even compiled (the next test).
    h.start_plugin("other", "2.0.0", &v2, json!({})).await;
    h.state("other", "running").await;
    let start = json!({"version": "2.0.0", "settings": {"mode": "b"}, "shared": {"k": 2}});
    let mut held = h.start_held(&v2, &start).await;
    h.start_plugin("probe", "1.0.1", &bytes, json!({"mode": "b"})).await;
    // Messages are taken in the order they came: the answer says that plugin.start was.
    assert_eq!(h.call("probe", "info", json!({})).await.unwrap()["version"], "1.0.1");
    held.write_all(&v2).await.unwrap();
    drop(held);
    // The one of the two that is stopped leaves its file.
    let data_dir = h.data_dir("probe");
    let stopped = |version: &str| data_dir.join(format!("stopped-{version}")).exists();
    let until = Instant::now() + Duration::from_secs(120);
    while !stopped("1.0.1") && !stopped("2.0.0") {
        assert!(Instant::now() < until, "neither version was stopped");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(stopped("2.0.0"), "the version taken back runs");
    let info = h.call("probe", "info", json!({})).await.unwrap();
    assert_eq!(
        (info["version"].clone(), info["settings"].clone()),
        (json!("1.0.1"), json!({"mode": "b"}))
    );
    assert_eq!(h.state("probe", "running").await["sha256"], sha.as_str());
}

// 4rtofl/Gasho.Daemon#475, 11: a version taken back before it was compiled is not compiled, and the next has its turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_taken_back_before_it_was_compiled_is_not_compiled() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let v2 = other_version(&bytes, "2");
    let start = json!({"version": "2.0.0", "settings": {}, "shared": {}});
    let mut held = h.start_held(&v2, &start).await;
    h.start_plugin("probe", "1.0.0", &bytes, json!({"mode": "a"})).await;
    assert_eq!(h.call("probe", "info", json!({})).await.unwrap()["version"], "1.0.0");
    held.write_all(&v2).await.unwrap();
    drop(held);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // An empty component, which has none of the exports: it fails once it is compiled, after the one before.
    h.start_plugin("empty", "1.0.0", b"\0asm\x0d\0\x01\0", json!({})).await;
    h.state("empty", "failed").await;
    let compiled = |bytes: &[u8]| {
        let name = format!("{}.cwasm", sha256(bytes));
        let engines = std::fs::read_dir(h.dir.path().join("cache/compiled")).unwrap();
        engines.into_iter().any(|e| e.unwrap().path().join(&name).exists())
    };
    assert!(compiled(&bytes) && !compiled(&v2));
    assert_eq!(h.state_of("probe").unwrap()["state"], "running");
}

// 4rtofl/Gasho.Epic#1478: the version, the settings and the shared values that change while a hub part is starting are
// those it reads once it runs, and it is told of each once.
#[tokio::test(flavor = "multi_thread")]
async fn what_changes_while_a_hub_part_starts_reaches_it() {
    let Some(bytes) = probe() else { return };
    let mut h = start().await;
    let mut start = json!({
        "version": "1.0.0", "settings": {"mode": "a"}, "shared": {"kept": 1, "changed": 1, "removed": 1},
    });
    let held = h.start_held(&bytes, &start).await;
    // The same component, named by another version.
    start["version"] = json!("1.0.1");
    h.send_held(&bytes, &start).await;
    h.send(json!({"type": "plugin.settings", "plugin": "probe", "settings": {"mode": "b"}}))
        .await;
    for m in [
        json!({"type": "plugin.shared", "plugin": "probe", "key": "changed", "value": 2}),
        json!({"type": "plugin.shared", "plugin": "probe", "key": "added", "value": 3}),
        json!({"type": "plugin.shared", "plugin": "probe", "key": "removed"}),
    ] {
        h.send(m).await;
    }
    h.let_run(held, &bytes).await;
    let info = h.call("probe", "info", json!({})).await.unwrap();
    assert_eq!(info["version"], "1.0.1");
    assert_eq!(info["settings"], json!({"mode": "b"}));
    for (k, v) in [
        ("kept", json!(1)),
        ("changed", json!(2)),
        ("added", json!(3)),
        ("removed", Value::Null),
    ] {
        let r = h.call("probe", "shared-get", json!({"key": k})).await.unwrap();
        assert_eq!(r["value"], v, "{k}");
    }
    let mut told: Vec<String> = h
        .told()
        .await
        .iter()
        .map(|t| {
            format!(
                "{} {}",
                t["what"].as_str().unwrap(),
                t["key"].as_str().unwrap_or_default()
            )
        })
        .collect();
    told.sort();
    assert_eq!(told, ["settings ", "shared added", "shared changed", "shared removed"]);
}

// 4rtofl/Gasho.Epic#1478: a hub part given the same values again while it starts is told nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_part_is_told_nothing_when_nothing_changed_while_it_started() {
    let Some(bytes) = probe() else { return };
    let mut h = start().await;
    let start = json!({"version": "1.0.0", "settings": {"mode": "a"}, "shared": {"k": 1}});
    let held = h.start_held(&bytes, &start).await;
    h.send_held(&bytes, &start).await;
    h.send(json!({"type": "plugin.settings", "plugin": "probe", "settings": {"mode": "a"}}))
        .await;
    h.send(json!({"type": "plugin.shared", "plugin": "probe", "key": "k", "value": 1}))
        .await;
    h.let_run(held, &bytes).await;
    assert_eq!(h.told().await, Vec::<Value>::new());
}

// The views and the shared values of the hub part go as gasho-daemon's go (plugin.view.*, plugin.shared.set).
#[tokio::test(flavor = "multi_thread")]
async fn views_contributions_and_shared_values_go_over_the_socket() {
    let Some(bytes) = probe_2_1() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    let app = json!({"kind": "web", "revision": 1, "narrow": false, "settings": {}});
    h.send(json!({
        "type": "plugin.view.render", "requestId": "v1", "plugin": "probe", "instance": "i1",
        "view": {"slot": "page", "id": "ok", "app": app},
    }))
    .await;
    let t = h.take(|m| m["requestId"] == "v1", Duration::from_secs(10)).await;
    assert_eq!(t["type"], "plugin.view.tree");
    assert_eq!(t["revision"], 1);
    let nodes = t["tree"]["nodes"].as_array().unwrap();
    assert_eq!(nodes[0]["part"]["val"]["text"], "instance i1");
    assert_eq!(nodes[1]["part"]["val"]["text"], "slot page");

    h.send(json!({
        "type": "plugin.view.event", "requestId": "e1", "plugin": "probe", "instance": "i1",
        "event": {"action": "toast", "key": "k1", "value": {"tag": "none"}},
    }))
    .await;
    let r = h.take(|m| m["requestId"] == "e1", Duration::from_secs(10)).await;
    assert_eq!(r["type"], "plugin.view.result");
    assert_eq!(r["screen"], json!([{"type": "toast", "message": "probe: k1"}]));

    h.send(json!({
        "type": "plugin.view.render", "requestId": "v2", "plugin": "probe", "instance": "i2",
        "view": {"slot": "page", "id": "ahead", "app": app},
    }))
    .await;
    let t = h.take(|m| m["requestId"] == "v2", Duration::from_secs(10)).await;
    assert!(t["error"].is_string() && t.get("tree").is_none(), "{t}");

    h.send(json!({
        "type": "plugin.view.contributions", "requestId": "c1", "plugin": "probe", "place": "session-categories",
        "app": app,
    }))
    .await;
    let t = h.take(|m| m["requestId"] == "c1", Duration::from_secs(10)).await;
    let nodes = t["tree"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 3);
    // As before 2.2, which added to the group of revision 2 only (4rtofl/Gasho.Daemon#474, 9).
    let group = json!({"id": "all", "title": "all", "collapsed": false, "children": [0, 1]});
    assert_eq!(nodes[2]["part"], json!({"tag": "group", "val": group}));
    assert_eq!(nodes[0]["part"]["val"], json!({"machine": "m1", "sessionId": "s1"}));

    h.call("probe", "invalidate", json!({"instance": "i1"})).await.unwrap();
    let m = h
        .take(|m| m["type"] == "plugin.view.invalidate", Duration::from_secs(5))
        .await;
    assert_eq!(
        (m["plugin"].clone(), m["instance"].clone()),
        (json!("probe"), json!("i1"))
    );
    h.call("probe", "refresh", json!({})).await.unwrap();
    let m = h
        .take(|m| m["type"] == "plugin.view.refresh", Duration::from_secs(5))
        .await;
    assert_eq!(m["plugin"], "probe");
    h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": "i1"}))
        .await;

    let id = h
        .ask(
            "probe",
            "shared-set",
            json!({"key": "k", "value": 3}),
            15_000,
            json!({}),
        )
        .await;
    let set = h
        .take(|m| m["type"] == "plugin.shared.set", Duration::from_secs(5))
        .await;
    assert_eq!(
        (set["plugin"].clone(), set["key"].clone(), set["value"].clone()),
        (json!("probe"), json!("k"), json!(3))
    );
    let rid = set["requestId"].clone();
    h.send(json!({"type": "plugin.shared.result", "requestId": rid})).await;
    assert_eq!(h.answer(&id, Duration::from_secs(10)).await.unwrap(), json!({}));
    assert_eq!(
        h.call("probe", "shared-get", json!({"key": "k"})).await.unwrap()["value"],
        3
    );
}

// 4rtofl/Gasho.Epic#1652: a view closed while its handler waits is dropped once the handler has ended; the part and its
// other views go on meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_closed_while_its_handler_waits_is_dropped_once_the_handler_ends() {
    for bytes in [probe_2_1(), probe()] {
        let Some(bytes) = bytes else { return };
        let (mut h, _) = running_probe(&bytes).await;
        for v in ["v1", "v2"] {
            let id = h.request_id();
            h.send(json!({
                "type": "plugin.view.render", "requestId": id, "plugin": "probe", "instance": v,
                "view": {
                    "slot": "page", "id": "ok", "app": {"kind": "web", "revision": 2, "narrow": false, "settings": {}},
                },
            }))
            .await;
            assert!(h.view_answer(&id).await["tree"].is_object());
        }
        let waiting = h.event("v1", "wait").await;
        h.answers("waiting", json!(1)).await;
        h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": "v1"}))
            .await;
        // For the screen it is closed at once.
        let toast = h.event("v1", "toast").await;
        assert_eq!(h.view_answer(&toast).await["error"], NO_VIEW);
        let toast = h.event("v2", "toast").await;
        assert_eq!(
            h.view_answer(&toast).await["screen"],
            json!([{"type": "toast", "message": "probe: k"}])
        );
        h.answers("dropped", json!([])).await;

        h.call("probe", "go", json!({})).await.unwrap();
        assert_eq!(
            h.view_answer(&waiting).await["screen"],
            json!([{"type": "toast", "message": "waited: v1"}])
        );
        h.answers("dropped", json!(["v1"])).await;
        // With no call under way, it is dropped at once.
        h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": "v2"}))
            .await;
        h.answers("dropped", json!(["v1", "v2"])).await;
    }
}

// 4rtofl/Gasho.Daemon#475, 12: a view closed before it was drawn is not made, and none is left behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_that_comes_right_after_a_render_leaves_no_view() {
    for bytes in [probe_2_1(), probe()] {
        let Some(bytes) = bytes else { return };
        let (mut h, _) = running_probe(&bytes).await;
        let mut drawing = Vec::new();
        for i in 0..50 {
            let (id, instance) = (h.request_id(), format!("v{i}"));
            h.send(json!({
                "type": "plugin.view.render", "requestId": id, "plugin": "probe", "instance": instance,
                "view": page("ok", 2),
            }))
            .await;
            h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": instance}))
                .await;
            drawing.push((id, instance));
        }
        // Each was drawn before its close, and dropped then, or never.
        let mut made = 0;
        for (id, instance) in drawing {
            let r = h.view_answer(&id).await;
            if r["tree"].is_object() {
                made += 1;
            } else {
                assert_eq!(r["error"], gasho_wasm_host::asked::CLOSED);
            }
            let toast = h.event(&instance, "toast").await;
            assert_eq!(h.view_answer(&toast).await["error"], NO_VIEW, "{instance}");
        }
        let mut dropped = 0;
        for _ in 0..200 {
            let all = h.call("probe", "dropped", json!({})).await.unwrap();
            dropped = all.as_array().unwrap().len();
            if dropped == made {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(dropped, made);
        // Asked for after the close, it is made.
        assert!(h.draw("v0", &page("ok", 2)).await["tree"].is_object());
        let toast = h.event("v0", "toast").await;
        assert!(h.view_answer(&toast).await["error"].is_null());
    }
}

impl Host {
    /// plugin.view.render of the view `instance` of "probe", and its answer.
    async fn draw(&mut self, instance: &str, view: &Value) -> Value {
        let id = self.request_id();
        self.send(json!({
            "type": "plugin.view.render", "requestId": id, "plugin": "probe", "instance": instance, "view": view,
        }))
        .await;
        self.view_answer(&id).await
    }

    /// plugin.view.event to it, and its answer.
    async fn act(&mut self, instance: &str, action: &str, value: Value) -> Value {
        let id = self.request_id();
        self.send(json!({
            "type": "plugin.view.event", "requestId": id, "plugin": "probe", "instance": instance,
            "event": {"action": action, "value": value},
        }))
        .await;
        self.view_answer(&id).await
    }
}

/// A view of the page `id`, in an app that draws the parts up to `revision`.
fn page(id: &str, revision: u32) -> Value {
    page_in("web", id, revision)
}

/// The same, in an app of `kind`.
fn page_in(kind: &str, id: &str, revision: u32) -> Value {
    json!({"slot": "page", "id": id, "app": {"kind": kind, "revision": revision, "narrow": false, "settings": {}}})
}

// 4rtofl/Gasho.Daemon#474, 1 to 3: a hub part of plugin API 2.2 draws with the parts of revision 2, as one of 2.1 with
// those of revision 1; an app that draws only those is told to update Gasho; a bad tree is not sent.
#[tokio::test(flavor = "multi_thread")]
async fn hub_parts_draw_with_the_parts_they_were_built_with() {
    for (bytes, revision) in [(probe_2_1(), 1), (probe(), 2)] {
        let Some(bytes) = bytes else { return };
        let (mut h, _) = running_probe(&bytes).await;
        let t = h.draw("v", &page("ok", 2)).await;
        assert_eq!((&t["revision"], t.get("error")), (&json!(revision), None), "{t}");
        let old = h.draw("old", &page_in("gpui", "ok", 1)).await;
        if revision == 1 {
            assert!(old["tree"].is_object(), "{old}");
            continue;
        }
        const OLD_APP: &str = "このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。";
        assert_eq!((&old["error"], old.get("tree")), (&json!(OLD_APP), None), "{old}");
        for (revision, error) in [(1, Some(OLD_APP)), (2, None)] {
            let id = h.request_id();
            h.send(json!({
                "type": "plugin.view.contributions", "requestId": id, "plugin": "probe", "place": "sidebar-badges",
                "app": page_in("gpui", "", revision)["app"],
            }))
            .await;
            let t = h.view_answer(&id).await;
            assert_eq!(t.get("error").and_then(Value::as_str), error, "{t}");
        }
        let bad = h.draw("bad", &page("header-twice", 2)).await;
        assert!(bad["error"].is_string() && bad.get("tree").is_none(), "{bad}");
        let none = h.draw("none", &page("none", 2)).await;
        assert_eq!(none["tree"], json!({"nodes": [], "fill": false}), "{none}");
    }
}

// 4rtofl/Gasho.Daemon#522, 2 and 4: Gasho.Web, which stays with revision 1, is told to open Gasho Canary for a hub part
// of 2.2; one of 2.1 is drawn there as in an app that draws both revisions.
#[tokio::test(flavor = "multi_thread")]
async fn gasho_web_is_told_to_open_gasho_canary_for_the_second_parts_only() {
    const NOT_ON_WEB: &str = "このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。";
    for (bytes, drawn) in [(probe_2_1(), true), (probe(), false)] {
        let Some(bytes) = bytes else { return };
        let (mut h, _) = running_probe(&bytes).await;
        let mut answers = Vec::new();
        for (kind, revision) in [("web", 1), ("gpui", 2)] {
            let view = page_in(kind, "ok", revision);
            let id = h.request_id();
            h.send(json!({
                "type": "plugin.view.contributions", "requestId": id, "plugin": "probe", "place": "session-categories",
                "app": view["app"],
            }))
            .await;
            let added = h.view_answer(&id).await;
            let view = h.draw("v", &view).await;
            answers.push([added, view].map(|t| (t["revision"].clone(), t["tree"].clone(), t["error"].clone())));
        }
        if drawn {
            assert!(answers[0].iter().all(|(_, tree, _)| tree.is_object()), "{answers:?}");
            assert_eq!(answers[0], answers[1]);
        } else {
            let said = (Value::Null, Value::Null, json!(NOT_ON_WEB));
            assert_eq!(answers[0], [said.clone(), said]);
        }
    }
}

// 4 to 7: `update`, the values of events, what is asked of the screen (with the permissions of plugin.start), and what
// is asked of it after the handler answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_view_of_the_second_parts_is_told_what_changed_and_asks_its_screen() {
    let Some(bytes) = probe() else { return };
    let mut h = start().await;
    h.daemons().await;
    let path = h.file("probe.wasm", &bytes);
    let mut start = json!({
        "type": "plugin.start", "plugin": "probe", "version": "1.0.0", "api": "2.2", "sha256": sha256(&bytes),
        "path": path, "dataDir": h.data_dir("probe"), "settings": {}, "shared": {}, "permissions": ["session.input"],
    });
    h.send(start.clone()).await;
    h.state("probe", "running").await;
    let mut view = page("ok", 2);
    h.draw("v1", &view).await;
    h.draw("v1", &view).await;
    view["params"] = json!({"a": "b"});
    view["app"]["kept"] = json!({"sort": "new"});
    view["drafts"] = json!(["k"]);
    h.draw("v1", &view).await;
    h.draw("v1", &view).await;
    let seen = h.call("probe", "seen", json!({})).await.unwrap();
    let kinds: Vec<&str> = seen
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_object().unwrap().keys().next().unwrap().as_str())
        .collect();
    assert_eq!(kinds, ["new", "render", "render", "update", "render", "render"]);
    let update = &seen[3]["update"];
    assert_eq!(
        (&update["params"], &update["kept"], &update["drafts"]),
        (&json!({"a": "b"}), &json!("new"), &json!(["k"]))
    );

    let r = h.act("v1", "echo", json!({"tag": "texts", "val": ["a", "b"]})).await;
    assert_eq!(r["screen"][0]["message"], r#"{"texts":["a","b"]}"#);
    let r = h.act("v1", "send-input", json!({"tag": "none"})).await;
    assert_eq!(
        r["screen"],
        json!([{"type": "send-input", "machine": "m1", "sessionId": "s1", "text": "text"}])
    );
    let r = h.act("v1", "end-terminal", json!({"tag": "none"})).await;
    assert!(r["error"].as_str().is_some_and(|e| e.ends_with("terminal")), "{r}");
    // The same component with other permissions: taken as it runs.
    start["permissions"] = json!(["terminal"]);
    h.send(start).await;
    let r = h.act("v1", "end-terminal", json!({"tag": "none"})).await;
    assert_eq!(r["screen"][0]["type"], "end-terminal", "{r}");
    let r = h.act("v1", "send-input", json!({"tag": "none"})).await;
    assert!(r["error"].as_str().is_some_and(|e| e.ends_with("session.input")), "{r}");

    let r = h.act("v1", "later", json!({"tag": "none"})).await;
    assert_eq!(r["screen"], json!([]));
    h.call("probe", "go", json!({})).await.unwrap();
    let m = h
        .take(|m| m["type"] == "plugin.view.screen", Duration::from_secs(5))
        .await;
    assert_eq!(
        m,
        json!({
            "type": "plugin.view.screen", "plugin": "probe", "instance": "v1",
            "actions": [{"type": "toast", "message": "later: v1"}],
        })
    );
    h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": "v1"}))
        .await;
    h.answers("dropped", json!(["v1"])).await;
    let there = h.call("probe", "screen-of", json!({"instance": "v1"})).await.unwrap();
    assert_eq!(there, json!(false));
    assert!(!h.kept.iter().any(|m| m["type"] == "plugin.view.screen"));
}

// gasho-plugin-host ends when gasho-hub closes the socket.
#[tokio::test(flavor = "multi_thread")]
async fn it_ends_when_the_socket_closes() {
    let mut h = start().await;
    h.writer = None;
    drop(std::mem::replace(
        &mut h.lines,
        BufReader::new(tokio::net::UnixStream::pair().unwrap().0.into_split().0).lines(),
    ));
    let status = tokio::time::timeout(Duration::from_secs(10), h.child.wait())
        .await
        .expect("it did not end")
        .unwrap();
    assert!(status.success(), "{status}");
}

// gasho-plugin-host started with no Unix socket at fd 3 (none, a file, a pipe) ends at once, saying why, before it
// writes anything there.
#[test]
fn it_ends_saying_why_when_fd_3_is_not_a_unix_socket() {
    use std::io::Read as _;
    use std::os::fd::FromRawFd as _;
    use std::os::unix::process::CommandExt as _;
    let dir = tempfile::tempdir().unwrap();
    let file = std::fs::File::create(dir.path().join("fd3")).unwrap();
    let mut fds = [0; 2];
    // SAFETY: pipe fills the two fds it is given; they are not left to the processes the other tests start.
    unsafe {
        assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
        for fd in fds {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        libc::fcntl(fds[0], libc::F_SETFL, libc::O_NONBLOCK);
    }
    // SAFETY: the two fds are this test's own, just made.
    let (mut pipe_r, pipe_w) = unsafe { (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1])) };
    for (what, fd, why) in [
        ("nothing", -1, FD_3_NOT_OPEN),
        ("a file", file.as_raw_fd(), FD_3_NOT_A_SOCKET),
        ("a pipe", pipe_w.as_raw_fd(), FD_3_NOT_A_SOCKET),
    ] {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_gasho-plugin-host"));
        cmd.arg("--cache-dir")
            .arg(dir.path().join("cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: only close, dup2 and fcntl between fork and exec.
        unsafe {
            cmd.pre_exec(move || {
                if fd < 0 {
                    libc::close(3);
                } else if fd == 3 {
                    let flags = libc::fcntl(3, libc::F_GETFD);
                    libc::fcntl(3, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                } else if libc::dup2(fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() > until {
                let _ = child.kill();
                panic!("with {what} at fd 3, it did not end");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut err = String::new();
        child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        assert!(!status.success(), "with {what} at fd 3: {status}");
        assert!(err.contains(why), "with {what} at fd 3, it said: {err}");
    }
    drop(pipe_w);
    let mut written = [0; 64];
    match pipe_r.read(&mut written) {
        Ok(0) => {}
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        r => panic!("it wrote to the pipe: {r:?} {:?}", String::from_utf8_lossy(&written)),
    }
    assert_eq!(std::fs::read(dir.path().join("fd3")).unwrap(), b"");
}

// `gasho-plugin-host check <hub.wasm>`: what CI's darwin-arm64 runs with the signed binary (完了の条件 7). It runs in
// a folder of its own under $TMPDIR, removed after.
#[test]
fn check_runs_a_hub_part_once() {
    let Some(bytes) = probe() else { return };
    let dir = tempfile::tempdir().unwrap();
    let file: &Path = &dir.path().join("hub.wasm");
    std::fs::write(file, &bytes).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_gasho-plugin-host"))
        .arg("check")
        .arg(file)
        .env("TMPDIR", tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["echo"]["params"], json!({"check": true}));
    assert_eq!(r["tree"]["nodes"].as_array().map(Vec::len), Some(4));
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}

// 4rtofl/Gasho.Daemon#464, 1: gasho-hub ends gasho-plugin-host, and every part with it, at a line of more than 8 MiB
// (Host::take fails at one).
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_too_large_for_gasho_hub_is_an_error_and_the_other_parts_go_on() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    h.start_plugin("other", "1.0.0", &bytes, json!({})).await;
    h.state("other", "running").await;

    let r = h.call("probe", "big", json!({"mb": 9})).await;
    assert_eq!(r, Err(ANSWER_TOO_LARGE.into()));
    let echo = h.call("other", "echo", json!({"n": 1})).await.unwrap();
    assert_eq!(echo["params"], json!({"n": 1}));
    // The part that answered it goes on too, and what fits goes whole.
    let r = h.call("probe", "big", json!({"mb": 7})).await.unwrap();
    assert_eq!(r.as_str().unwrap().len(), 7 << 20);
}

// plugin.status is of every plugin: a long error of one is not to keep the others' state from gasho-hub.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_error_of_a_part_that_does_not_start_is_cut_in_plugin_status() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    h.start_plugin("bad", "1.0.0", &bytes, json!({"initErrorMb": 9})).await;
    let st = h.state("bad", "failed").await;
    assert_eq!(st["error"].as_str().unwrap(), "x".repeat(2000));
    assert_eq!(h.state_of("probe").unwrap()["state"], "running");
}

const TRAPPED: &str =
    "プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。";

// 4rtofl/Gasho.Daemon#476, 11: a part that ends with an error of its own (a panic is a trap) says so in one line, in the
// answers and in plugin.status; the log has where in the part it was. The words: wasm-host/tests/errors.rs.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_panics_is_told_of_in_one_line() {
    for bytes in [probe_2_1(), probe()].into_iter().flatten() {
        let logs = tempfile::NamedTempFile::new().unwrap();
        let mut h = start_logging(logs.reopen().unwrap().into()).await;
        h.daemons().await;
        h.start_plugin("probe", "1.0.0", &bytes, json!({})).await;
        // In a view's handler: beside the button that was pressed.
        h.state("probe", "running").await;
        assert!(h.draw("i1", &page("ok", 2)).await["tree"].is_object());
        let r = h.act("i1", "panic", json!({"tag": "none"})).await;
        assert_eq!(r["error"], TRAPPED);
        assert_eq!(h.state("probe", "failed").await["error"], TRAPPED);
        // In a method.
        h.state("probe", "running").await;
        assert_eq!(h.call("probe", "panic", json!({})).await, Err(TRAPPED.into()));
        assert_eq!(h.state("probe", "failed").await["error"], TRAPPED);
        // In init.
        h.start_plugin("bad", "1.0.0", &bytes, json!({"initPanic": true})).await;
        assert_eq!(h.state("bad", "failed").await["error"], TRAPPED);

        let log = std::fs::read_to_string(logs.path()).unwrap();
        for said in ["probe: its hub part stopped", "bad: its hub part does not run"] {
            let line = format!("plugin {said}: error while executing at wasm backtrace:\n");
            assert!(log.contains(&line), "{line}: {log}");
        }
    }
}

// 4rtofl/Gasho.Daemon#464, 2
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_value_of_more_than_64_kb_is_an_error_and_is_not_sent() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    // As JSON, with its quotes: 64 KB and a byte.
    let over = json!({"key": "k", "value": "x".repeat((64 << 10) - 1)});
    let r = h.call("probe", "shared-set", over).await.unwrap();
    assert_eq!(r, json!({"user": SHARED_TOO_LARGE}));
    assert!(h.sent("plugin.shared.set").await.is_empty());

    let most = json!({"key": "k", "value": "x".repeat((64 << 10) - 2)});
    let id = h.ask("probe", "shared-set", most, 15_000, json!({})).await;
    let set = h
        .take(|m| m["type"] == "plugin.shared.set", Duration::from_secs(5))
        .await;
    h.send(json!({"type": "plugin.shared.result", "requestId": set["requestId"]}))
        .await;
    assert_eq!(h.answer(&id, Duration::from_secs(10)).await.unwrap(), json!({}));
}

// 4rtofl/Gasho.Daemon#464, 3
#[tokio::test(flavor = "multi_thread")]
async fn too_much_given_to_daemons_call_is_an_error_and_is_not_sent() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    // Numbers that are longer once read and written again: 3 MB as the part gives them, more than 8 MiB as sent.
    let grows = format!("[1e15{}]", ",1e15".repeat(600_000));
    for p in [
        json!({"machine": "m1", "method": "m", "params": "x".repeat(5 << 20)}),
        json!({"machine": "m1", "method": "x".repeat(5 << 20), "params": null}),
        json!({"machine": "m1", "method": "m", "raw": grows}),
    ] {
        let r = h.call("probe", "daemons-call", p).await.unwrap();
        assert_eq!(r, json!({"user": GIVEN_TOO_MUCH}));
    }
    assert!(h.sent("daemons.call").await.is_empty());

    // What gasho-hub itself refuses, in its own words, still goes to it.
    let p = json!({"machine": "m1", "method": "m", "params": "x".repeat(1 << 20)});
    let id = h.ask("probe", "daemons-call", p, 15_000, json!({})).await;
    let call = h.take(|m| m["type"] == "daemons.call", Duration::from_secs(10)).await;
    h.send(json!({"type": "daemons.result", "requestId": call["requestId"], "result": 1}))
        .await;
    assert_eq!(
        h.answer(&id, Duration::from_secs(10)).await.unwrap(),
        json!({"result": 1})
    );
}

// 4rtofl/Gasho.Daemon#464, 4 (what is told and when, to the message: gasho-wasm-host's redraws.rs).
#[tokio::test(flavor = "multi_thread")]
async fn views_invalidated_again_and_again_are_told_of_once_each_at_a_time() {
    let Some(bytes) = probe() else { return };
    let (mut h, _) = running_probe(&bytes).await;
    assert!(h.draw("i1", &page("ok", 2)).await["tree"].is_object());
    assert!(h.draw("i2", &page("ok", 2)).await["tree"].is_object());
    let began = Instant::now();
    let p = json!({"instances": ["i1", "i2", "none"], "times": 5000});
    h.call("probe", "redraw", p).await.unwrap();
    tokio::time::sleep(GATHER * 10).await;
    let told = h.sent("plugin.view.invalidate").await;
    let refreshed = h.sent("plugin.view.refresh").await.len();
    let most = 1 + (began.elapsed().as_millis() / GATHER.as_millis()) as usize;
    let of = |i: &str| told.iter().filter(|m| m["instance"] == i).count();
    for n in [of("i1"), of("i2"), refreshed] {
        assert!((1..=most).contains(&n), "{n} of at most {most}");
    }
    assert_eq!(of("i1") + of("i2"), told.len(), "only of the views it has");

    // One that was closed is not told of, and one more asked later is.
    h.send(json!({"type": "plugin.view.close", "plugin": "probe", "instance": "i1"}))
        .await;
    let until = Instant::now() + Duration::from_secs(10);
    while h.call("probe", "dropped", json!({})).await.unwrap() != json!(["i1"]) {
        assert!(Instant::now() < until, "the view was not dropped");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.call("probe", "redraw", json!({"instances": ["i1", "i2"], "times": 1}))
        .await
        .unwrap();
    tokio::time::sleep(GATHER * 10).await;
    let told = h.sent("plugin.view.invalidate").await;
    assert_eq!(
        told,
        [json!({"type": "plugin.view.invalidate", "plugin": "probe", "instance": "i2"})]
    );
}
