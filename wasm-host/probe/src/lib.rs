// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A daemon part for the tests: each method tries one thing the host allows or refuses, and says what came of it.
//
// - "echo": its params, the caller, the kind and the session of the call.
// - "info": host.id, version, api, machine, settings, folders, data-dir.
// - "gh-read" / "gh-write": github.read / github.write with params.args (and params.repo).
// - "write-on-go": github.write as "gh-write", once "go" was called, and what came of it for "late"; with params.answer,
//   the method answers at once, and a task it leaves behind writes. "late": what came of these, in order.
// - "run": process.run of params.command with params.args (params.cwd, params.env: an object; params.timeoutMs,
//   params.maxOutput); with params.lengths, how long stdout and stderr are, in their place.
// - "spawn": process.spawn of params.command (as "run", without its limits), writing params.stdin and reading its stdout until
//   it ends.
// - "read": the file at params.path; "write": writes params.text to params.path and reads it back.
// - "env": the environment it sees, and its arguments.
// - "connect": a TCP connection to params.addr; "lookup": a name lookup of params.host.
// - "spin": a loop that never ends; "alloc": params.mb megabytes, touched.
// - "big": a string of params.mb megabytes.
// - "invalidate": ui-host.invalidate(params.instance); "refresh": ui-host.refresh; "redraw": both, for each of
//   params.instances, params.times times over.
// - "shared-set": shared.set(params.key, params.value); "shared-get": shared.get(params.key).
// - "hub": hub.call(params.method, params.params): "x" and {} where they are not given.
// - "changed": what lifecycle.changed was told, in order.
// - "waiting": how many handlers wait (action "wait") or writes ("write-on-go"); "go": lets them go on; "dropped": the instances of the views
//   dropped, in order.
// - "wait-file": waits until params.path is there, then does params.then (its method and params), if any;
//   "waiting-calls": how many wait so.
// - "log": host.log, and a line on stdout and stderr.
// - "panic": a panic (the part traps), also as the action of a view's event.
//
// Its init fails with a user error of as many megabytes as its setting "initErrorMb" says, if any, and panics when
// it has the setting "initPanic".
//
// And what plugin API 2.1 added (not with the feature api-2-0, which builds the same part against plugin API 2.0's WIT,
// wit-2.0/, as the plugins released for it are; the feature api-2-1 builds it against 2.1's, wit-2.1/):
//
// - "attachment": github.read-attachment of params.url: its media type and its bytes, or null when anyone may read it.
// - "stat", "read-folder", "read-text", "real-path": files, of params.path.
// - "messages": sessions.messages of params.id (params.max).
// - "can-ask": sessions.can-ask-copy of params.id.
// - "ask": sessions.ask-copy of params.id with params.prompt (params.model, params.effort, params.timeoutMs), and its
//   answer; "ask-drop": the same, dropped without waiting for the answer.
//
// And what plugin API 2.2 added (with none of the features):
//
// - "session": sessions.get of params.id, with what 2.2 added to a session; "call-session": the session of the call.
// - "start" / "launch": sessions.start / sessions.launch in params.cwd (params.agent, params.model, params.effort,
//   params.tables).
// - "remove-unused": worktrees.remove-unused of params.path (params.branch, params.force, params.pushed,
//   params.unusedForMs).
// - "gh-write-noted": github.write-noted with params.summary, else as "gh-write".
// - "change-all": every import that changes a session or a worktree, once each (change_all); "change-in-run": the same,
//   from lifecycle.run.
// - "attachment-src": the src of github.read-attachment of params.url, or null when anyone may read it.
//
// "wrote" says what became of each github.write called outside a method, in order: {"from", "said"}. lifecycle.run and
// session-stopped ask for one, and so do the views (action "write", and what ui_2.rs says).
//
// Its views draw by their id (gasho-plugin.json `contributes`): "ok" a few nodes, "ahead" a part that names a node
// after it, "twice" a node held twice, "many" more nodes than a tree may have, "spin" a render that never ends. Their
// handle answers "toast" with screen.toast and "open" with screen.open-url, "fail" with a user error, and "wait" with
// screen.toast once "go" was called. session-stopped answers with "probe: <session id>". `run` goes on until `stop`,
// which leaves the file "stopped" in the data-dir.
//
// Those are the views with the features api-2-0 and api-2-1 (ui_1.rs). Without them, they are of plugin API 2.2
// (ui_2.rs), and the method "seen" says what was called of them; "screen-of": ui-host.screen-of(params.instance), and
// params.times toasts there. They draw "ok" with a head, "ahead", "twice", "many" and "spin" as above, "header-twice" a
// node that the head holds too, "wrong-menu" a card whose menu is a text, "large" 5 MiB, "large-ok" 3 MiB, "none" no
// node. Their handle answers "echo" with the value of the event, "asks" with all that 2.2 added to `screen`, and
// "later" asks the view's screen after it returned, once "go" was called. GitHub is written to by the render of "writes"
// and the contributions of "writes", by the actions "write", "write-noted" and "write-fails", and
// by "write-later" after it returned, once "go" was called. "change-all" and "change-later" are the method "change-all"
// from there.
use std::io::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde_json::{Value, json};

#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
wit_bindgen::generate!({
    path: "../wit",
    world: "gasho:plugin/daemon-plugin",
    generate_all,
});
#[cfg(feature = "api-2-0")]
wit_bindgen::generate!({
    path: "wit-2.0",
    world: "gasho:plugin/daemon-plugin",
    generate_all,
});
#[cfg(feature = "api-2-1")]
wit_bindgen::generate!({
    path: "wit-2.1",
    world: "gasho:plugin/daemon-plugin",
    generate_all,
});

#[cfg(any(feature = "api-2-0", feature = "api-2-1"))]
mod ui_1;
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
mod ui_2;

use exports::gasho::plugin::hooks::Notification;
use exports::gasho::plugin::{hooks, lifecycle, methods};
use gasho::plugin::types::{CallContext, LogLevel, PluginError, Session};
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
use gasho::plugin::worktrees;
#[cfg(not(feature = "api-2-0"))]
use gasho::plugin::{files, sessions};
use gasho::plugin::{github, host, hub, process, shared, ui_host};

struct Probe;

// Statics, not thread_local: each call of an export (an async task of its own) may have thread-local storage of its own.
static CHANGED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
/// The handlers (action "wait") and the writes ("write-on-go") that wait, and whether they may go on.
static WAITING: AtomicU32 = AtomicU32::new(0);
static GO: AtomicBool = AtomicBool::new(false);
/// The calls of "wait-file" that wait.
static WAITING_CALLS: AtomicU32 = AtomicU32::new(0);
static STOPPED: AtomicBool = AtomicBool::new(false);
/// The instances of the views dropped, in order.
static DROPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// What came of the writes of "write-on-go", in order: gh's stdout, or why not.
static LATE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether lifecycle.run is to change the sessions and the worktrees (method "change-in-run").
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
static CHANGE_IN_RUN: AtomicBool = AtomicBool::new(false);

/// What became of the github.write called outside a method.
static WROTE: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// Changes GitHub from what `from` names, which is the title: `gh issue edit`.
async fn gh_write(from: &str) {
    let args = ["issue", "edit", "1", "--repo", "o/r", "--title", from]
        .map(String::from)
        .to_vec();
    let r = github::write(args, write_options("o/r".into())).await;
    wrote(from, r);
}

/// The same from an export that is not async, which cannot wait: what is refused is answered at once.
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
fn gh_write_now(from: &str) {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    if std::pin::pin!(gh_write(from)).poll(&mut cx).is_pending() {
        WROTE.lock().unwrap().push(json!({"from": from, "said": "not refused"}));
    }
}

/// The same with github.write-noted; `gh issue close` when `from` is "fail".
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
async fn gh_write_noted(summary: &str, from: &str) {
    let args = if from == "fail" {
        vec!["issue", "close", "1", "--repo", "o/r"]
    } else {
        vec!["issue", "edit", "1", "--repo", "o/r", "--title", from]
    };
    let args = args.into_iter().map(String::from).collect();
    let r = github::write_noted(summary.into(), args, write_options("o/r".into())).await;
    wrote(from, r);
}

fn wrote(from: &str, r: Result<github::Output, gasho::plugin::types::ExecError>) {
    let said = r.map_or_else(|e| e.message, |o| o.stdout);
    WROTE.lock().unwrap().push(json!({"from": from, "said": said}));
}

fn write_options(repo: String) -> github::WriteOptions {
    github::WriteOptions {
        repo,
        timeout_ms: None,
        max_output: None,
    }
}

fn user(e: impl ToString) -> PluginError {
    PluginError::User(e.to_string())
}

fn s(p: &Value, k: &str) -> String {
    p.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn strings(p: &Value, k: &str) -> Vec<String> {
    p.get(k)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The names and texts of an object.
fn pairs(p: &Value, k: &str) -> Vec<(String, String)> {
    p.get(k)
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn exec_error(e: gasho::plugin::types::ExecError) -> Value {
    json!({
        "error": e.message, "exitCode": e.exit_code, "notFound": e.not_found, "killed": e.killed,
        "stdout": e.stdout, "stderr": e.stderr, "forPerson": e.for_person,
    })
}

fn plugin_error(e: PluginError) -> Value {
    match e {
        PluginError::User(m) => json!({"user": m}),
        PluginError::Internal(m) => json!({"internal": m}),
    }
}

impl lifecycle::Guest for Probe {
    fn init() -> Result<(), PluginError> {
        host::log(LogLevel::Info, "probe: init");
        let settings: Value = serde_json::from_str(&host::settings()).unwrap_or(Value::Null);
        if settings.get("initPanic").is_some() {
            panic!("probe: init panics");
        }
        match settings.get("initErrorMb").and_then(Value::as_u64) {
            Some(mb) => Err(user("x".repeat((mb as usize) << 20))),
            None => Ok(()),
        }
    }

    async fn run() -> Result<(), PluginError> {
        gh_write("run").await;
        while !STOPPED.load(Ordering::SeqCst) {
            #[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
            if CHANGE_IN_RUN.swap(false, Ordering::SeqCst) {
                change_all().await;
            }
            wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
        }
        Ok(())
    }

    async fn stop() {
        STOPPED.store(true, Ordering::SeqCst);
        let _ = std::fs::write(format!("{}/stopped", host::data_dir()), "");
    }

    fn changed(what: String, key: Option<String>) {
        CHANGED.lock().unwrap().push(json!({"what": what, "key": key}));
    }
}

/// Waits until "go" was called.
async fn go() {
    WAITING.fetch_add(1, Ordering::SeqCst);
    while !GO.load(Ordering::SeqCst) {
        wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
    }
    WAITING.fetch_sub(1, Ordering::SeqCst);
}

async fn write_on_go(args: Vec<String>, repo: String) {
    go().await;
    let came = match github::write(args, write_options(repo)).await {
        Ok(o) => o.stdout,
        Err(e) => e.message,
    };
    LATE.lock().unwrap().push(came);
}

async fn call(method: &str, p: Value, context: CallContext) -> Result<Value, PluginError> {
    Ok(match method {
        "echo" => json!({
            "params": p,
            "caller": context.caller(),
            "kind": context.kind(),
            "session": context.session().map(|s| s.id()),
        }),
        #[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
        "call-session" => context.session().map_or(Value::Null, |s| ui_2::session_json(&s)),
        "info" => {
            let m = host::machine();
            json!({
                "id": host::id(), "version": host::version(), "api": host::api(),
                "machine": {"id": m.id, "name": m.name},
                "settings": serde_json::from_str::<Value>(&host::settings()).unwrap_or(Value::Null),
                "folders": host::folders(), "dataDir": host::data_dir(),
            })
        }
        "gh-read" => {
            let options = github::ReadOptions {
                max_age_seconds: Some(0),
                repo: p.get("repo").and_then(Value::as_str).map(str::to_string),
                timeout_ms: None,
                max_output: None,
            };
            match github::read(strings(&p, "args"), options).await {
                Ok(o) => json!({"stdout": o.stdout, "stderr": o.stderr}),
                Err(e) => exec_error(e),
            }
        }
        "gh-write" => match github::write(strings(&p, "args"), write_options(s(&p, "repo"))).await {
            Ok(o) => json!({"stdout": o.stdout, "stderr": o.stderr}),
            Err(e) => exec_error(e),
        },
        #[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
        "gh-write-noted" => {
            let options = write_options(s(&p, "repo"));
            match github::write_noted(s(&p, "summary"), strings(&p, "args"), options).await {
                Ok(o) => json!({"stdout": o.stdout, "stderr": o.stderr}),
                Err(e) => exec_error(e),
            }
        }
        #[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
        "attachment-src" => match github::read_attachment(s(&p, "url")).await {
            Ok(a) => json!(a.map(|a| a.src())),
            Err(e) => exec_error(e),
        },
        "wrote" => Value::Array(WROTE.lock().unwrap().clone()),
        "write-on-go" => {
            let write = write_on_go(strings(&p, "args"), s(&p, "repo"));
            if p.get("answer") == Some(&json!(true)) {
                wit_bindgen::spawn_local(write);
            } else {
                write.await;
            }
            json!({})
        }
        "late" => json!(LATE.lock().unwrap().clone()),
        "run" => {
            let options = process::RunOptions {
                cwd: p.get("cwd").and_then(Value::as_str).map(str::to_string),
                env: pairs(&p, "env"),
                stdin: p.get("stdin").and_then(Value::as_str).map(|t| t.as_bytes().to_vec()),
                timeout_ms: p.get("timeoutMs").and_then(Value::as_u64).map(|t| t as u32),
                max_output: p.get("maxOutput").and_then(Value::as_u64).map(|m| m as u32),
            };
            let r = process::run(s(&p, "command"), strings(&p, "args"), options).await;
            if p.get("lengths") == Some(&json!(true)) {
                return Ok(match r {
                    Ok(o) => json!({"stdout": o.stdout.len(), "stderr": o.stderr.len()}),
                    Err(e) => json!({"error": e.message, "killed": e.killed}),
                });
            }
            match r {
                Ok(o) => json!({"stdout": o.stdout, "stderr": o.stderr}),
                Err(e) => exec_error(e),
            }
        }
        "spawn" => {
            let options = process::SpawnOptions {
                cwd: p.get("cwd").and_then(Value::as_str).map(str::to_string),
                env: pairs(&p, "env"),
            };
            let child = match process::spawn(&s(&p, "command"), &strings(&p, "args"), &options) {
                Ok(c) => c,
                Err(e) => return Ok(exec_error(e)),
            };
            let (mut tx, rx) = wit_stream::new::<u8>();
            let written = child.write_stdin(rx);
            let stdin = s(&p, "stdin").into_bytes();
            let stdout = child.read_stdout();
            wit_bindgen::spawn_local(async move {
                let _ = tx.write_all(stdin).await;
                drop(tx);
            });
            let out = stdout.collect().await;
            let _ = written.await;
            let status = child.wait().await;
            json!({"stdout": String::from_utf8_lossy(&out), "code": status.code, "signal": status.signal})
        }
        "read" => match std::fs::read_to_string(s(&p, "path")) {
            Ok(t) => json!({"text": t}),
            Err(e) => json!({"error": e.to_string()}),
        },
        "write" => {
            let path = s(&p, "path");
            match std::fs::write(&path, s(&p, "text")).and_then(|_| std::fs::read_to_string(&path)) {
                Ok(t) => json!({"text": t}),
                Err(e) => json!({"error": e.to_string()}),
            }
        }
        "env" => json!({
            "vars": std::env::vars().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
            "args": std::env::args().collect::<Vec<_>>(),
        }),
        "connect" => match std::net::TcpStream::connect(s(&p, "addr")) {
            Ok(_) => json!({"connected": true}),
            Err(e) => json!({"error": e.to_string()}),
        },
        "lookup" => {
            use std::net::ToSocketAddrs as _;
            match (s(&p, "host").as_str(), 443).to_socket_addrs() {
                Ok(a) => json!({"addrs": a.map(|a| a.to_string()).collect::<Vec<_>>()}),
                Err(e) => json!({"error": e.to_string()}),
            }
        }
        "spin" => spin(),
        "alloc" => {
            let mb = p.get("mb").and_then(Value::as_u64).unwrap_or(600) as usize;
            let mut v: Vec<u8> = Vec::new();
            for _ in 0..mb {
                let mut chunk = vec![1u8; 1 << 20];
                chunk[0] = 2;
                v.extend_from_slice(&chunk);
            }
            json!({"len": v.len()})
        }
        "big" => {
            let mb = p.get("mb").and_then(Value::as_u64).unwrap_or(1) as usize;
            Value::String("x".repeat(mb << 20))
        }
        "redraw" => {
            let instances = strings(&p, "instances");
            for _ in 0..p.get("times").and_then(Value::as_u64).unwrap_or(1) {
                ui_host::refresh();
                for i in &instances {
                    ui_host::invalidate(i);
                }
            }
            json!({})
        }
        "invalidate" => {
            ui_host::invalidate(&s(&p, "instance"));
            json!({})
        }
        "refresh" => {
            ui_host::refresh();
            json!({})
        }
        "shared-set" => {
            match shared::set(s(&p, "key"), p.get("value").cloned().unwrap_or(Value::Null).to_string()).await {
                Ok(()) => json!({}),
                Err(e) => plugin_error(e),
            }
        }
        "shared-get" => match shared::get(s(&p, "key")).await {
            Ok(v) => json!({"value": v.and_then(|v| serde_json::from_str::<Value>(&v).ok())}),
            Err(e) => plugin_error(e),
        },
        "hub" => {
            let method = p.get("method").and_then(Value::as_str).unwrap_or("x").to_string();
            let params = p.get("params").cloned().unwrap_or_else(|| json!({})).to_string();
            match hub::call(method, params).await {
                Ok(v) => json!({"result": v}),
                Err(e) => plugin_error(e),
            }
        }
        "changed" => Value::Array(CHANGED.lock().unwrap().clone()),
        "waiting" => json!(WAITING.load(Ordering::SeqCst)),
        "go" => {
            GO.store(true, Ordering::SeqCst);
            json!({})
        }
        "wait-file" => {
            WAITING_CALLS.fetch_add(1, Ordering::SeqCst);
            while !std::path::Path::new(&s(&p, "path")).exists() {
                wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
            }
            WAITING_CALLS.fetch_sub(1, Ordering::SeqCst);
            if let Some(then) = p.get("then") {
                let params = then.get("params").cloned().unwrap_or_default();
                return Box::pin(call(&s(then, "method"), params, context)).await;
            }
            json!({"version": host::version(), "stopped": STOPPED.load(Ordering::SeqCst)})
        }
        "waiting-calls" => json!(WAITING_CALLS.load(Ordering::SeqCst)),
        "dropped" => json!(DROPPED.lock().unwrap().clone()),
        "log" => {
            host::log(LogLevel::Warn, "probe: host.log");
            println!("probe: stdout");
            let _ = writeln!(std::io::stderr(), "probe: stderr");
            json!({})
        }
        "fail" => return Err(user("probe: failed")),
        "fail-inside" => return Err(PluginError::Internal(format!("probe: no {}", s(&p, "what")))),
        "panic" => panic!("probe: panic"),
        _ => return call_2_1(method, p).await,
    })
}

#[cfg(feature = "api-2-0")]
async fn call_2_1(method: &str, _p: Value) -> Result<Value, PluginError> {
    Err(user(format!("no method {method}")))
}

#[cfg(not(feature = "api-2-0"))]
fn kind(k: files::FileKind) -> &'static str {
    match k {
        files::FileKind::File => "file",
        files::FileKind::Folder => "folder",
        files::FileKind::Link => "link",
        files::FileKind::Other => "other",
    }
}

#[cfg(not(feature = "api-2-0"))]
fn ask(p: &Value) -> Result<sessions::Asked, PluginError> {
    let options = sessions::AskOptions::new();
    if let Some(m) = p.get("model").and_then(Value::as_str) {
        options.set_model(m);
    }
    if let Some(e) = p.get("effort").and_then(Value::as_str) {
        options.set_effort(e);
    }
    if let Some(ms) = p.get("timeoutMs").and_then(Value::as_u64) {
        options.set_timeout_ms(ms as u32);
    }
    sessions::ask_copy(&s(p, "id"), &s(p, "prompt"), options)
}

#[cfg(not(feature = "api-2-0"))]
async fn call_2_1(method: &str, p: Value) -> Result<Value, PluginError> {
    Ok(match method {
        "attachment" => match github::read_attachment(s(&p, "url")).await {
            Ok(Some(a)) => json!({"mediaType": a.media_type(), "data": a.data()}),
            Ok(None) => Value::Null,
            Err(e) => exec_error(e),
        },
        "stat" => match files::stat(s(&p, "path")).await {
            Ok(Some(i)) => json!({"kind": kind(i.kind), "size": i.size, "modified": i.modified, "stamp": i.stamp}),
            Ok(None) => Value::Null,
            Err(e) => plugin_error(e),
        },
        "read-folder" => match files::read_folder(s(&p, "path")).await {
            Ok(l) => l.into_iter().map(|e| json!([e.name, kind(e.kind)])).collect(),
            Err(e) => plugin_error(e),
        },
        "read-text" => match files::read_text(s(&p, "path")).await {
            Ok(t) => json!({"text": t}),
            Err(e) => plugin_error(e),
        },
        "real-path" => match files::real_path(s(&p, "path")).await {
            Ok(t) => json!({"path": t}),
            Err(e) => plugin_error(e),
        },
        "messages" => {
            let max = p.get("max").and_then(Value::as_u64).unwrap_or(50) as u32;
            match sessions::messages(s(&p, "id"), max).await {
                Ok(l) => l
                    .iter()
                    .map(|m| json!({"id": m.id(), "role": m.role(), "text": m.text(), "at": m.at()}))
                    .collect(),
                Err(e) => plugin_error(e),
            }
        }
        "can-ask" => match sessions::can_ask_copy(&s(&p, "id")) {
            Ok(()) => json!({"ok": true}),
            Err(e) => json!({"ok": false, "why": e}),
        },
        "ask" => match ask(&p) {
            Ok(asked) => match asked.answer().await {
                Ok(a) => json!({"answer": a}),
                Err(e) => plugin_error(e),
            },
            Err(e) => plugin_error(e),
        },
        "ask-drop" => match ask(&p) {
            Ok(asked) => {
                drop(asked);
                json!({})
            }
            Err(e) => plugin_error(e),
        },
        _ => return call_2_2(method, p).await,
    })
}

#[cfg(feature = "api-2-1")]
async fn call_2_2(method: &str, _p: Value) -> Result<Value, PluginError> {
    Err(user(format!("no method {method}")))
}

#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
fn launch_options(p: &Value) -> sessions::LaunchOptions {
    let options = sessions::LaunchOptions::new(&s(p, "cwd"));
    if let Some(a) = p.get("agent").and_then(Value::as_str) {
        options.set_agent(a);
    }
    if let Some(m) = p.get("model").and_then(Value::as_str) {
        options.set_model(m);
    }
    if let Some(e) = p.get("effort").and_then(Value::as_str) {
        options.set_effort(e);
    }
    if let Some(on) = p.get("tables").and_then(Value::as_bool) {
        options.set_tables(on);
    }
    options
}

#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
fn launch_error(e: sessions::LaunchError) -> Value {
    match e {
        sessions::LaunchError::Failed(e) => json!({"error": e}),
        sessions::LaunchError::NeedsTrust(w) => json!({"needsTrust": w}),
    }
}

/// Calls every import that changes a session or a worktree, one after the other: of the session "s1" and the worktree
/// "/w".
#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
async fn change_all() {
    let named = json!({"cwd": "/src/app"});
    let options = launch_options(&named);
    options.set_name("#7 をレビュー");
    let _ = sessions::launch(options).await;
    let _ = sessions::start(launch_options(&named)).await;
    let _ = sessions::resume("s1".into()).await;
    let _ = sessions::wake("s1".into()).await;
    let _ = sessions::send_input("s1".into(), "秘密の文".into(), sessions::InputOptions::new()).await;
    let _ = sessions::remove("s1".into()).await;
    let how = || worktrees::RemoveOptions {
        branch: None,
        force: false,
        pushed: Vec::new(),
    };
    let _ = worktrees::remove("/w".into(), how()).await;
    let _ = worktrees::remove_unused("/w".into(), how(), 0).await;
}

#[cfg(not(any(feature = "api-2-0", feature = "api-2-1")))]
async fn call_2_2(method: &str, p: Value) -> Result<Value, PluginError> {
    Ok(match method {
        "session" => sessions::get(&s(&p, "id")).map_or(Value::Null, |s| ui_2::session_json(&s)),
        "start" => match sessions::start(launch_options(&p)).await {
            Ok(r) => json!({"id": r.id, "warning": r.warning}),
            Err(e) => launch_error(e),
        },
        "launch" => match sessions::launch(launch_options(&p)).await {
            Ok(id) => json!({"id": id}),
            Err(e) => launch_error(e),
        },
        "change-all" => {
            change_all().await;
            Value::Null
        }
        "change-in-run" => {
            CHANGE_IN_RUN.store(true, Ordering::SeqCst);
            Value::Null
        }
        "remove-unused" => {
            let options = worktrees::RemoveOptions {
                branch: p.get("branch").and_then(Value::as_str).map(str::to_string),
                force: p.get("force") == Some(&json!(true)),
                pushed: strings(&p, "pushed"),
            };
            let unused_for = p.get("unusedForMs").and_then(Value::as_u64).unwrap_or(0);
            match worktrees::remove_unused(s(&p, "path"), options, unused_for).await {
                Ok(r) => json!({"sessions": r.sessions, "warning": r.warning}),
                Err(worktrees::RemoveUnusedError::Failed(e)) => json!({"error": e}),
                Err(worktrees::RemoveUnusedError::HasChanges(c)) => {
                    json!({"uncommitted": c.uncommitted, "unpushed": c.unpushed})
                }
                Err(worktrees::RemoveUnusedError::InUse(why)) => json!({"inUse": why}),
            }
        }
        _ => return ui_2::call(method, &p).ok_or_else(|| user(format!("no method {method}"))),
    })
}

#[inline(never)]
fn spin() -> Value {
    let mut n: u64 = 0;
    loop {
        n = std::hint::black_box(n.wrapping_add(1));
        if n == u64::MAX {
            return json!(n);
        }
    }
}

impl methods::Guest for Probe {
    async fn call(method: String, params: String, context: CallContext) -> Result<String, PluginError> {
        let p = serde_json::from_str(&params).unwrap_or(Value::Null);
        call(&method, p, context).await.map(|v| v.to_string())
    }
}

impl hooks::Guest for Probe {
    async fn session_stopped(session: Session) -> Option<Notification> {
        gh_write("session-stopped").await;
        Some(Notification {
            title: format!("probe: {}", session.id()),
            body: Some(session.cwd()),
        })
    }
}

export!(Probe);
