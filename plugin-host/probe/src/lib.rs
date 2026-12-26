// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A hub part for the tests of gasho-plugin-host: each method tries one thing the host allows or refuses, and says what
// came of it.
//
// - "echo": its params, the caller, the kind, the machine and the session of the call.
// - "info": hub-host.id, version, api, settings, data-dir.
// - "daemons": daemons.all (each machine, online, plugin-version), daemons.sessions and daemons.worktrees.
// - "daemons-call": daemons.call(params.machine, params.method, params.params); params.raw, when given, is the JSON given
//   as it is.
// - "read": the file at params.path; "write": writes params.text to params.path and reads it back.
// - "env": the environment it sees, and its arguments.
// - "connect": a TCP connection to params.addr; "lookup": a name lookup of params.host.
// - "spin": a loop that never ends; "panic": a panic (the part traps), also as the action of a view's event.
// - "sleep": waits params.ms (in the host: its code does not run meanwhile), then answers.
// - "invalidate": ui-host.invalidate(params.instance); "refresh": ui-host.refresh; "redraw": params.times times, refresh
//   and the invalidate of each of params.instances.
// - "big": a string of params.mb MB.
// - "shared-set": shared.set(params.key, params.value); "shared-get": shared.get(params.key).
// - "changed": what lifecycle.changed was told, in order; "inits": how many times init ran in this instance (1);
//   "runs": how many times run began in it (1, once the host has called it).
// - "waiting": how many handlers wait (action "wait"); "go": lets them end; "dropped": the instances of the views
//   dropped, in order.
// - "log": hub-host.log, and a line on stdout and stderr.
// - "fail": a user error.
//
// Its init fails with a user error of settings.initErrorMb MB, when that is set, and panics when settings.initPanic is.
//
// And what plugin API 2.2 added (without the feature api-2-1):
//
// - "machines": the agents and the profiles of each of daemons.all; "sessions-more": what 2.2 added to a session, of each
//   of daemons.sessions.
// - "daemons-call-with": daemons.call-with, as "daemons-call" (params.summary, params.timeoutMs).
// - "set-setting": hub-host.set-setting(params.key, params.value).
//
// Its views draw by their id: "ok" a few nodes (with the instance, the slot and the clicks), "ahead" a part that names
// a node after it. Their handle answers "toast" with screen.toast, "fail" with a user error, and "wait" with screen.toast
// once "go" was called. Its contributions to "session-categories" are a group with an item for each session. Its stop
// leaves the file "stopped-<version>" in its data-dir.
//
// Those are the views with the feature api-2-1 (ui_1.rs), which builds it against plugin API 2.1's WIT. Without it, they
// are the daemon probe's of plugin API 2.2 (../../../wasm-host/probe/src/ui_2.rs; its lib.rs says what they do), with the
// methods "seen" and "screen-of".
use std::io::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use serde_json::{Value, json};

#[cfg(not(feature = "api-2-1"))]
wit_bindgen::generate!({
    path: "../../wasm-host/wit",
    world: "gasho:plugin/hub-plugin",
    generate_all,
});
#[cfg(feature = "api-2-1")]
wit_bindgen::generate!({
    path: "../../wasm-host/probe/wit-2.1",
    world: "gasho:plugin/hub-plugin",
    generate_all,
});

#[cfg(feature = "api-2-1")]
mod ui_1;
/// The views of the daemon probe.
#[cfg(not(feature = "api-2-1"))]
#[path = "../../../wasm-host/probe/src/ui_2.rs"]
mod ui_2;

use exports::gasho::plugin::{lifecycle, methods};
use gasho::plugin::types::{CallContext, LogLevel, PluginError, Session, Worktree};
use gasho::plugin::{daemons, hub_host, shared, ui_host};

struct Probe;

// Statics, not thread_local: each call of an export (an async task of its own) may have thread-local storage of its own.
static CHANGED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
static INITS: AtomicU32 = AtomicU32::new(0);
static RUNS: AtomicU32 = AtomicU32::new(0);
/// The handlers that wait (action "wait"), and whether they may end.
static WAITING: AtomicU32 = AtomicU32::new(0);
static GO: AtomicBool = AtomicBool::new(false);
/// The instances of the views dropped, in order.
static DROPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn user(e: impl ToString) -> PluginError {
    PluginError::User(e.to_string())
}

fn s(p: &Value, k: &str) -> String {
    p.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn plugin_error(e: PluginError) -> Value {
    match e {
        PluginError::User(m) => json!({"user": m}),
        PluginError::Internal(m) => json!({"internal": m}),
    }
}

// What ui_2.rs asks of GitHub and of the sessions, which a hub part does not have.
#[cfg(not(feature = "api-2-1"))]
async fn gh_write(_from: &str) {}
#[cfg(not(feature = "api-2-1"))]
fn gh_write_now(_from: &str) {}
#[cfg(not(feature = "api-2-1"))]
async fn gh_write_noted(_summary: &str, _from: &str) {}
#[cfg(not(feature = "api-2-1"))]
async fn change_all() {}

impl lifecycle::Guest for Probe {
    fn init() -> Result<(), PluginError> {
        INITS.fetch_add(1, Ordering::SeqCst);
        hub_host::log(LogLevel::Info, "probe: init");
        let settings: Value = serde_json::from_str(&hub_host::settings()).unwrap_or(Value::Null);
        if settings.get("initPanic").is_some() {
            panic!("probe: init panics");
        }
        match settings.get("initErrorMb").and_then(Value::as_u64) {
            Some(mb) => Err(user("x".repeat((mb as usize) << 20))),
            None => Ok(()),
        }
    }

    async fn run() -> Result<(), PluginError> {
        RUNS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop() {
        let _ = std::fs::write(format!("{}/stopped-{}", hub_host::data_dir(), hub_host::version()), "");
    }

    fn changed(what: String, key: Option<String>) {
        CHANGED.lock().unwrap().push(json!({"what": what, "key": key}));
    }
}

fn session_json(s: &Session) -> Value {
    json!({
        "id": s.id(), "machine": s.machine(), "cwd": s.cwd(), "status": s.status(), "agent": s.agent(),
        "profile": s.profile(),
    })
}

fn worktree_json(w: &Worktree) -> Value {
    json!({"machine": w.machine(), "path": w.path(), "branch": w.branch(), "sessions": w.sessions()})
}

async fn call(method: &str, p: Value, context: CallContext) -> Result<Value, PluginError> {
    Ok(match method {
        "echo" => json!({
            "params": p,
            "caller": context.caller(),
            "kind": context.kind(),
            "machine": context.machine(),
            "session": context.session().map(|s| session_json(&s)),
        }),
        "info" => json!({
            "id": hub_host::id(), "version": hub_host::version(), "api": hub_host::api(),
            "settings": serde_json::from_str::<Value>(&hub_host::settings()).unwrap_or(Value::Null),
            "dataDir": hub_host::data_dir(),
        }),
        "daemons" => json!({
            "all": daemons::all().iter().map(|w| {
                let m = w.machine();
                json!({"id": m.id, "name": m.name, "online": w.online(), "pluginVersion": w.plugin_version()})
            }).collect::<Vec<_>>(),
            "sessions": daemons::sessions().iter().map(session_json).collect::<Vec<_>>(),
            "worktrees": daemons::worktrees().iter().map(worktree_json).collect::<Vec<_>>(),
        }),
        "daemons-call" => {
            let params = match p.get("raw").and_then(Value::as_str) {
                Some(raw) => raw.to_string(),
                None => p.get("params").cloned().unwrap_or(Value::Null).to_string(),
            };
            match daemons::call(s(&p, "machine"), s(&p, "method"), params).await {
                Ok(v) => json!({"result": serde_json::from_str::<Value>(&v).unwrap_or(Value::Null)}),
                Err(e) => plugin_error(e),
            }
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
        "panic" => panic!("probe: panic"),
        "sleep" => {
            let ms = p.get("ms").and_then(Value::as_u64).unwrap_or(1000);
            wasi::clocks::monotonic_clock::wait_for(ms * 1_000_000).await;
            json!({"slept": ms})
        }
        "invalidate" => {
            ui_host::invalidate(&s(&p, "instance"));
            json!({})
        }
        "refresh" => {
            ui_host::refresh();
            json!({})
        }
        "redraw" => {
            for _ in 0..p.get("times").and_then(Value::as_u64).unwrap_or(1) {
                ui_host::refresh();
                for i in p.get("instances").and_then(Value::as_array).into_iter().flatten() {
                    ui_host::invalidate(i.as_str().unwrap_or_default());
                }
            }
            json!({})
        }
        "big" => {
            let mb = p.get("mb").and_then(Value::as_u64).unwrap_or(1) as usize;
            Value::String("x".repeat(mb << 20))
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
        "changed" => Value::Array(CHANGED.lock().unwrap().clone()),
        "inits" => json!(INITS.load(Ordering::SeqCst)),
        "runs" => json!(RUNS.load(Ordering::SeqCst)),
        "waiting" => json!(WAITING.load(Ordering::SeqCst)),
        "go" => {
            GO.store(true, Ordering::SeqCst);
            json!({})
        }
        "dropped" => json!(DROPPED.lock().unwrap().clone()),
        "log" => {
            hub_host::log(LogLevel::Warn, "probe: hub-host.log");
            println!("probe: stdout");
            let _ = writeln!(std::io::stderr(), "probe: stderr");
            json!({})
        }
        "fail" => return Err(user("probe: failed")),
        _ => return call_2_2(method, p).await,
    })
}

#[cfg(feature = "api-2-1")]
async fn call_2_2(method: &str, _p: Value) -> Result<Value, PluginError> {
    Err(user(format!("no method {method}")))
}

#[cfg(not(feature = "api-2-1"))]
fn agent_json(a: &daemons::Agent) -> Value {
    json!({
        "id": a.id(), "status": a.status(), "canLaunch": a.can_launch(), "operations": a.operations(),
        "models": a.models().iter().map(|m| {
            json!({"id": m.id(), "name": m.name(), "efforts": m.efforts(), "defaultEffort": m.default_effort()})
        }).collect::<Vec<_>>(),
    })
}

#[cfg(not(feature = "api-2-1"))]
async fn call_2_2(method: &str, p: Value) -> Result<Value, PluginError> {
    Ok(match method {
        "machines" => daemons::all()
            .iter()
            .map(|w| {
                let agents: Vec<Value> = w.agents().iter().map(agent_json).collect();
                json!({"id": w.machine().id, "agents": agents, "profiles": w.profiles()})
            })
            .collect(),
        "sessions-more" => daemons::sessions().iter().map(ui_2::session_json).collect(),
        "daemons-call-with" => {
            let options = daemons::CallOptions::new();
            if let Some(t) = p.get("summary").and_then(Value::as_str) {
                options.set_summary(t);
            }
            if let Some(ms) = p.get("timeoutMs").and_then(Value::as_u64) {
                options.set_timeout_ms(ms as u32);
            }
            let params = p.get("params").cloned().unwrap_or(Value::Null).to_string();
            match daemons::call_with(s(&p, "machine"), s(&p, "method"), params, options).await {
                Ok(v) => json!({"result": serde_json::from_str::<Value>(&v).unwrap_or(Value::Null)}),
                Err(e) => plugin_error(e),
            }
        }
        "set-setting" => {
            let value = p.get("value").cloned().unwrap_or(Value::Null).to_string();
            match hub_host::set_setting(s(&p, "key"), value).await {
                Ok(()) => json!({}),
                Err(e) => plugin_error(e),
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

export!(Probe);
