// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon parts of plugins on this working server (plugins.ts, docs/plugins.md of 4rtofl/Gasho.Legacy). The Gasho
// server says which plugins to run and which version of each ("plugins"); gasho-daemon asks it for the code it does not
// have yet ("plugin.code.get"), keeps it in its cache, and runs each daemon part in a process of its own
// (plugin_host.rs). Calls from the plugins' web parts come as "plugin.request" and are answered with "plugin.response".
// A new version is started beside the old one and takes the calls once it is ready; the old one ends when its calls
// have (hot reload). What runs is told to the Gasho server with "plugin.status", which also tells it that this
// gasho-daemon runs plugins at all. What the daemon parts ask gh for (ctx.github) is run here, by one GitHubProxy for
// all of them (github.rs). Their events for the web parts (ctx.emit) go to the Gasho server as "plugin.event", at most
// once a second for each topic.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{
    DaemonPluginEntry, DaemonPluginStatus, DaemonPluginStatusState, DaemonToHub, LocalWire, MachineWire,
    PluginStopNotification, SessionWire,
};
use gasho_wasm_host::errors::cut;
use indexmap::IndexMap;
use serde_json::Value;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::github::GitHubProxy;
use crate::log;
use crate::plugin_host::{Answer, HostEvent, HostProcess, Init, NOT_RUNNING};
use crate::plugin_runs::RunOf;
use crate::util::{aside, js_len};
use crate::wasm_plugins::WasmPlugins;

/// The plugin API this gasho-daemon runs plugins of: PLUGIN_API of the plugin SDK (packages/plugin-sdk/src/exports.js
/// of 4rtofl/Gasho.Web), which the Gasho server holds against a plugin's `api` to tell whether this gasho-daemon is too
/// old for its daemon part. Raised with the SDK, also when only its web part changed; when the SDK's daemon part
/// (daemon.ts, host.ts) changes, what changed is done here first. CI fails when this is older than the SDK's
/// (scripts/check-plugin-api.ts).
pub const PLUGIN_API: &str = "1.31";
/// Calls a plugin runs at once; more wait.
const MAX_CONCURRENT: usize = 8;
/// A daemon part that ends this many times within the window is not started again (until it is changed).
const MAX_CRASHES: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
const BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long the Gasho server may take to hand over a daemon part's code.
const CODE_WAIT: Duration = Duration::from_secs(30);
/// How long a notification waits for what the daemon parts say of a session that stopped (onSessionStop).
const SESSION_STOP: Duration = Duration::from_secs(5);
/// What a notification of onSessionStop may hold, in characters; more is not sent to the Gasho server.
const STOP_TITLE_MAX: usize = 120;
const STOP_BODY_MAX: usize = 300;
/// Events of a topic are passed on at most this often; of those in between, the last one, when the time comes.
const EVENT_EVERY: Duration = Duration::from_secs(1);
/// Versions of a plugin's code kept in the cache.
const KEEP_VERSIONS: usize = 5;

const FAILED: &str = "処理に失敗しました。詳しくは、working server の gasho-daemon のログを見てください。";
const NOT_HERE: &str = "この working server の gasho-daemon は、プラグインを動かさない設定です（GASHO_PLUGINS）。";
const NO_SESSION: &str = "このセッションは見つかりません。";
pub(crate) const NO_ANSWER: &str = "working server から応答がありません。";
const NO_CODE: &str = "Gasho サーバーから daemon.js を受け取れませんでした。";
const BAD_PLUGIN: &str = "プラグインの指定が正しくありません。";
const TOO_MANY_CRASHES: &str = "10分間に5回止まったので、起動し直すのをやめました。";

/// The version that failed, and why; not started again until the plugin changes or is turned off and on. `retry`: it
/// failed before a process started (its code was not handed over, or no Node.js), so the next list tries again; the
/// Gasho server sends the list after each reconnection.
#[derive(Clone)]
struct Failed {
    hash: String,
    error: String,
    retry: bool,
}

/// A plugin this gasho-daemon was told about.
struct Slot {
    /// Tells this slot from one made later for the same plugin (after it was removed).
    serial: u64,
    entry: DaemonPluginEntry,
    /// The process taking the calls.
    proc: Option<Arc<HostProcess>>,
    /// A new version being started.
    starting: Option<Arc<HostProcess>>,
    failed: Option<Failed>,
    crashes: Vec<Instant>,
    backoff: Duration,
    restart: Option<JoinHandle<()>>,
    /// Wakes the calls waiting for a process, or for room (MAX_CONCURRENT).
    wake: Arc<Notify>,
    /// Calls running.
    running: usize,
}

/// The events of one topic of a plugin: when the last was passed on, and the newest one waiting for its turn.
#[derive(Default)]
struct Topic {
    sent_at: Option<Instant>,
    waiting: Option<(Value, bool)>,
    timer: Option<JoinHandle<()>>,
}

type CodeFile = Shared<BoxFuture<'static, Result<PathBuf, String>>>;

/// Code asked of the Gasho server and not handed over yet.
struct CodeWaiter {
    answer: oneshot::Sender<Result<String, String>>,
    ask_again: Arc<Notify>,
}

#[derive(Default)]
struct Inner {
    slots: IndexMap<String, Slot>,
    serial: u64,
    /// By plugin and version.
    code: HashMap<(String, String), CodeWaiter>,
    /// The code files being fetched, by plugin and version: one fetch for all who need it.
    fetching: HashMap<(String, String), CodeFile>,
    last_status: String,
    /// By plugin and topic.
    topics: HashMap<(String, String), Topic>,
    /// gasho-daemon is stopping (stop_all): no daemon part starts any more.
    closed: bool,
}

type SendFn = Arc<dyn Fn(DaemonToHub) + Send + Sync>;
type SessionOf = Arc<dyn Fn(String) -> BoxFuture<'static, Option<SessionWire>> + Send + Sync>;
type Folders = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

pub struct PluginOptions {
    /// Where the daemon parts' code is kept, one folder per plugin and version.
    pub cache_dir: PathBuf,
    /// Where each daemon part keeps its own files, one folder per plugin.
    pub data_dir: PathBuf,
    pub machine: MachineWire,
    pub send: SendFn,
    /// The session a call names, as gasho-daemon tracks it; none for one it does not.
    pub session: SessionOf,
    /// The folders Gasho offers to start sessions in, now.
    pub folders: Folders,
    /// Runs gh for the daemon parts (ctx.github).
    pub github: Arc<GitHubProxy>,
    /// How a session's agent runs for the daemon parts (ctx.session.run, plugin API 1.31).
    pub run: RunOf,
    /// False when GASHO_PLUGINS=none: no daemon part runs here.
    pub enabled: bool,
    /// The components of plugin API 2 (wasm_plugins.rs): they run in place of daemon.js.
    pub wasm: Option<Arc<WasmPlugins>>,
}

pub struct PluginRunner {
    opts: PluginOptions,
    inner: Mutex<Inner>,
}

fn new_slot(serial: u64, entry: DaemonPluginEntry) -> Slot {
    Slot {
        serial,
        entry,
        proc: None,
        starting: None,
        failed: None,
        crashes: Vec::new(),
        backoff: BACKOFF,
        restart: None,
        wake: Arc::new(Notify::new()),
        running: 0,
    }
}

fn same(a: &Option<Arc<HostProcess>>, b: &Arc<HostProcess>) -> bool {
    a.as_ref().is_some_and(|a| Arc::ptr_eq(a, b))
}

/// The first `max` characters (UTF-16 code units, as `slice` counts them).
fn js_slice(s: &str, max: usize) -> String {
    if js_len(s) <= max {
        return s.into();
    }
    let units: Vec<u16> = s.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// Whether a plugin's id and a version can name the folders of its code.
fn valid(id: &str, hash: &str) -> bool {
    let mut chars = id.chars();
    let id_ok = (2..=32).contains(&id.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let hash_ok = hash.len() == 16 && hash.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
    id_ok && hash_ok
}

impl PluginRunner {
    pub fn new(opts: PluginOptions) -> Arc<Self> {
        Arc::new(PluginRunner {
            opts,
            inner: Mutex::new(Inner::default()),
        })
    }

    /// The components that run in place of daemon.js, of the plugins that have one this gasho-daemon serves: none
    /// with GASHO_PLUGINS=none.
    fn wasm_here(&self) -> Option<&Arc<WasmPlugins>> {
        self.opts.wasm.as_ref().filter(|_| self.opts.enabled)
    }

    /// What the Gasho server says should run here.
    pub fn update(self: &Arc<Self>, entries: Vec<DaemonPluginEntry>) {
        let (components, entries): (Vec<_>, Vec<_>) = entries
            .into_iter()
            .partition(|e| self.wasm_here().is_some() && crate::wasm_plugins::runs_component(e));
        if let Some(w) = &self.opts.wasm {
            w.update(components);
        }
        let mut seen = Vec::new();
        let mut stops = Vec::new();
        let mut ensure = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            for entry in entries {
                let id = entry.id.clone();
                seen.push(id.clone());
                if !inner.slots.contains_key(&id) {
                    inner.serial += 1;
                    let serial = inner.serial;
                    inner.slots.insert(id.clone(), new_slot(serial, entry.clone()));
                }
                let slot = inner.slots.get_mut(&id).unwrap();
                let was = std::mem::replace(&mut slot.entry, entry);
                if !slot.entry.run || !self.opts.enabled {
                    // Turned off: forgotten failures, so that turning it on again tries again.
                    slot.failed = None;
                    slot.crashes.clear();
                    stops.push(Self::halt(&mut inner, &id));
                    continue;
                }
                if !was.run || was.hash != slot.entry.hash {
                    slot.failed = None;
                    slot.crashes.clear();
                } else if slot.failed.as_ref().is_some_and(|f| f.retry) {
                    slot.failed = None;
                }
                // Also to a version still starting: it was given the settings of when it was started.
                for p in [&slot.proc, &slot.starting].into_iter().flatten() {
                    if p.hash == slot.entry.hash {
                        p.settings(slot.entry.settings.clone());
                    }
                }
                ensure.push(id);
            }
            let gone: Vec<String> = inner.slots.keys().filter(|id| !seen.contains(id)).cloned().collect();
            for id in gone {
                stops.push(Self::halt(&mut inner, &id));
                inner.slots.shift_remove(&id);
            }
        }
        for procs in stops {
            for p in procs {
                tokio::spawn(async move { p.retire().await });
            }
        }
        for id in ensure {
            let me = self.clone();
            tokio::spawn(async move { me.ensure(id).await });
        }
        self.status(false);
    }

    /// The code of a daemon part, as the Gasho server handed it over.
    pub fn on_code(&self, plugin: String, hash: String, code: Option<String>, error: Option<String>) {
        let Some(w) = self.inner.lock().unwrap().code.remove(&(plugin, hash)) else {
            return;
        };
        let _ = w.answer.send(match code {
            Some(c) => Ok(c),
            None => Err(error.unwrap_or_else(|| NO_CODE.into())),
        });
    }

    /// Connected to the Gasho server (again): the code still awaited is asked for again, as an answer on its way is
    /// lost with the old connection.
    pub fn connected(&self) {
        for w in self.inner.lock().unwrap().code.values() {
            w.ask_again.notify_one();
        }
    }

    /// A call from a plugin's web part, answered with plugin.response.
    #[allow(clippy::too_many_arguments)]
    pub async fn request(
        self: &Arc<Self>,
        request_id: String,
        plugin: String,
        session_id: Option<String>,
        method: String,
        params: Option<Value>,
        timeout_ms: i64,
        write: bool,
        caller: &str,
    ) {
        let reply = |result: Option<Value>, error: Option<String>| {
            (self.opts.send)(DaemonToHub::PluginResponse {
                error,
                request_id: request_id.clone(),
                result,
            })
        };
        if !self.opts.enabled {
            return reply(None, Some(NOT_HERE.into()));
        }
        let runs = self
            .inner
            .lock()
            .unwrap()
            .slots
            .get(&plugin)
            .is_some_and(|s| s.entry.run);
        if let Some(w) = self.opts.wasm.as_ref().filter(|w| !runs && w.has(&plugin)) {
            let mut session = None;
            if let Some(id) = session_id {
                session = (self.opts.session)(id).await;
                if session.is_none() {
                    return reply(None, Some(NO_SESSION.into()));
                }
            }
            let session = session.map(|s| self.component_session(&s));
            let timeout_ms = if timeout_ms == 0 { 15_000 } else { timeout_ms };
            let timeout = Duration::from_millis(timeout_ms.clamp(1000, 120_000) as u64);
            return match w
                .request(
                    &request_id,
                    &plugin,
                    session,
                    method.clone(),
                    params,
                    timeout,
                    write,
                    caller,
                )
                .await
            {
                Ok(data) => reply(data, None),
                Err(f) => {
                    if !f.user {
                        log!("plugin {plugin}: {method} failed: {}", aside(&f.error));
                    }
                    reply(None, Some(if f.user { f.error } else { FAILED.into() }))
                }
            };
        }
        if !runs {
            return reply(None, Some(NOT_RUNNING.into()));
        }
        let mut session = None;
        if let Some(id) = session_id {
            session = (self.opts.session)(id).await;
            if session.is_none() {
                return reply(None, Some(NO_SESSION.into()));
            }
        }
        let timeout_ms = if timeout_ms == 0 { 15_000 } else { timeout_ms };
        let timeout = Duration::from_millis(timeout_ms.clamp(1000, 120_000) as u64);
        let (proc, serial, settings) = match self.take(&plugin, timeout).await {
            Ok(t) => t,
            Err(e) => return reply(None, Some(e)),
        };
        let a = proc
            .call(&method, params, session, settings, timeout, write, false)
            .await;
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(slot) = inner.slots.get_mut(&plugin).filter(|s| s.serial == serial) {
                slot.running -= 1;
                slot.wake.notify_one();
            }
        }
        match a {
            Answer::Ok(data) => reply(data, None),
            Answer::Err { error, user } => {
                if !user {
                    log!("plugin {plugin}: {method} failed: {}", aside(&error));
                }
                reply(None, Some(if user { error } else { FAILED.into() }))
            }
        }
    }

    fn hearing_stop(&self, inner: &Inner) -> Vec<(String, Arc<HostProcess>, serde_json::Map<String, Value>)> {
        if !self.opts.enabled {
            return Vec::new();
        }
        inner
            .slots
            .values()
            .filter(|s| s.entry.run && s.entry.session_stop == Some(true))
            .filter_map(|s| {
                let p = s.proc.as_ref().filter(|p| p.alive())?;
                Some((s.entry.id.clone(), p.clone(), s.entry.settings.clone()))
            })
            .collect()
    }

    /// Whether a daemon part running here may have something to say when a session stops.
    pub fn hears_session_stop(&self) -> bool {
        !self.hearing_stop(&self.inner.lock().unwrap()).is_empty()
            || self.opts.wasm.as_ref().is_some_and(|w| w.hears_session_stop())
    }

    /// A session as the components see it.
    fn component_session(&self, s: &SessionWire) -> gasho_wasm_host::core::Session {
        crate::wasm_plugins::session_of(&self.opts.machine.id, &serde_json::to_value(s).unwrap_or_default())
    }

    /// What the daemon parts say of a session that ended a turn (onSessionStop, plugin API 1.15): the first answer, in
    /// the order of the plugins, of those asked at the same time. Nothing for a session not started from Gasho, and
    /// when none answers within SESSION_STOP: Gasho's own notification is sent then.
    pub async fn session_stop(&self, session_id: &str) -> Option<PluginStopNotification> {
        let asked = self.hearing_stop(&self.inner.lock().unwrap());
        let components = self.opts.wasm.as_ref().filter(|w| w.hears_session_stop());
        if asked.is_empty() && components.is_none() {
            return None;
        }
        let session = (self.opts.session)(session_id.into()).await.filter(|s| s.managed)?;
        let from_components = {
            let session = self.component_session(&session);
            async move {
                match components {
                    Some(w) => w.session_stop(session).await,
                    None => None,
                }
            }
        };
        let answers = futures_util::future::join_all(asked.into_iter().map(|(id, proc, settings)| {
            let session = session.clone();
            async move {
                let a = proc
                    .call(
                        "onSessionStop",
                        None,
                        Some(session),
                        settings,
                        SESSION_STOP,
                        false,
                        true,
                    )
                    .await;
                let data = match a {
                    Answer::Ok(data) => data,
                    Answer::Err { error, .. } => {
                        log!("plugin {id}: onSessionStop failed: {}", aside(&error));
                        return None;
                    }
                };
                stop_notification(&id, data.as_ref())
            }
        }));
        let (answers, from_components) = futures_util::future::join(answers, from_components).await;
        answers.into_iter().flatten().next().or(from_components)
    }

    /// Tells the Gasho server what runs here (also that this gasho-daemon runs plugins at all).
    pub fn status(&self, force: bool) {
        let msg = {
            let mut inner = self.inner.lock().unwrap();
            let plugins: Vec<DaemonPluginStatus> = inner
                .slots
                .values()
                .map(|s| {
                    let mut st = DaemonPluginStatus {
                        error: None,
                        hash: None,
                        id: s.entry.id.clone(),
                        sha256: None,
                        state: DaemonPluginStatusState::Off,
                    };
                    if !self.opts.enabled || !s.entry.run {
                        return st;
                    }
                    if let Some(f) = &s.failed {
                        st.state = DaemonPluginStatusState::Failed;
                        st.error = Some(f.error.clone());
                        st.hash = s.proc.as_ref().map(|p| p.hash.clone());
                    } else if let Some(p) = s.proc.as_ref().filter(|p| p.alive()) {
                        st.state = DaemonPluginStatusState::Running;
                        st.hash = Some(p.hash.clone());
                    } else {
                        st.state = DaemonPluginStatusState::Stopped;
                    }
                    st
                })
                .collect();
            let mut plugins = plugins;
            let wasm_on = self.wasm_here().is_some();
            if let Some(w) = &self.opts.wasm {
                plugins.extend(w.status());
            }
            let msg = DaemonToHub::PluginStatus {
                api: PLUGIN_API.into(),
                plugins,
                // The plugin API 2 that runs here: the Gasho server sends the views' messages only when it is said.
                wasm_api: wasm_on.then(|| gasho_wasm_host::API.into()),
            };
            let json = serde_json::to_string(&msg).unwrap_or_default();
            if !force && json == inner.last_status {
                return;
            }
            inner.last_status = json;
            msg
        };
        (self.opts.send)(msg);
    }

    /// The folders Gasho offers to start sessions in changed: the running daemon parts hear of it.
    pub fn folders_changed(&self) {
        if let Some(w) = &self.opts.wasm {
            w.folders_changed();
        }
        let folders = (self.opts.folders)();
        let inner = self.inner.lock().unwrap();
        for slot in inner.slots.values() {
            for p in [&slot.proc, &slot.starting].into_iter().flatten() {
                p.folders(folders.clone());
            }
        }
    }

    /// Ends every daemon part, as gasho-daemon is stopping: each runs its `stop` at once, its calls aborted (a service
    /// manager does not wait the DRAIN of a hot reload), and is killed when it takes longer than STOP. None starts
    /// again.
    pub async fn stop_all(&self) {
        let procs: Vec<Arc<HostProcess>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            let ids: Vec<String> = inner.slots.keys().cloned().collect();
            ids.iter().flat_map(|id| Self::halt(&mut inner, id)).collect()
        };
        let components = async {
            if let Some(w) = &self.opts.wasm {
                w.stop_all().await;
            }
        };
        futures_util::future::join(
            futures_util::future::join_all(procs.iter().map(|p| p.stop())),
            components,
        )
        .await;
    }

    /// The components of plugin API 2, when they run here.
    pub fn components(&self) -> Option<&Arc<WasmPlugins>> {
        self.wasm_here()
    }

    /// What runs the components, whether they run now or not (what the Gasho server says it relays is kept there).
    pub fn component_host(&self) -> Option<&Arc<WasmPlugins>> {
        self.opts.wasm.as_ref()
    }

    // ---- events ----

    /// An event of a daemon part: passed on to the Gasho server at once when its topic had none in the last second;
    /// otherwise it waits for the second to end, replacing any event of the topic that waits already. An old version
    /// being replaced (hot reload) tells nothing any more.
    fn event(
        self: &Arc<Self>,
        id: &str,
        serial: u64,
        proc: &Arc<HostProcess>,
        topic: String,
        data: Value,
        retain: bool,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let Some(slot) = inner.slots.get(id).filter(|s| s.serial == serial) else {
            return;
        };
        if (!same(&slot.proc, proc) && !same(&slot.starting, proc)) || !slot.entry.run {
            return;
        }
        let key = (id.to_string(), topic.clone());
        let t = inner.topics.entry(key.clone()).or_default();
        let wait = t.sent_at.map_or(Duration::ZERO, |at| {
            (at + EVENT_EVERY).saturating_duration_since(Instant::now())
        });
        if t.timer.is_none() && wait.is_zero() {
            t.sent_at = Some(Instant::now());
            drop(inner);
            return self.pass(id, topic, data, retain);
        }
        t.waiting = Some((data, retain));
        if t.timer.is_some() {
            return;
        }
        let me = self.clone();
        let id = id.to_string();
        t.timer = Some(tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let e = {
                let mut inner = me.inner.lock().unwrap();
                let runs = inner.slots.get(&id).is_some_and(|s| s.serial == serial && s.entry.run);
                let Some(t) = inner.topics.get_mut(&key) else { return };
                t.timer = None;
                let e = t.waiting.take();
                if e.is_some() && runs {
                    t.sent_at = Some(Instant::now());
                }
                e.filter(|_| runs)
            };
            if let Some((data, retain)) = e {
                me.pass(&id, key.1, data, retain);
            }
        }));
    }

    fn pass(&self, id: &str, topic: String, data: Value, retain: bool) {
        (self.opts.send)(DaemonToHub::PluginEvent {
            data: Some(data),
            plugin: id.into(),
            retain: retain.then_some(true),
            topic,
        });
    }

    // ---- processes ----

    /// A process to call, once one is ready and has room (counted as running); or why there is none.
    async fn take(
        &self,
        id: &str,
        timeout: Duration,
    ) -> Result<(Arc<HostProcess>, u64, serde_json::Map<String, Value>), String> {
        let until = Instant::now() + timeout;
        loop {
            let wake = {
                let mut inner = self.inner.lock().unwrap();
                let Some(slot) = inner.slots.get_mut(id) else {
                    return Err(NOT_RUNNING.into());
                };
                if !slot.entry.run {
                    return Err(NOT_RUNNING.into());
                }
                let alive = slot.proc.as_ref().filter(|p| p.alive()).cloned();
                if let Some(f) = &slot.failed
                    && f.hash == slot.entry.hash
                    && alive.is_none()
                {
                    return Err(format!("このプラグインを動かせません：{}", f.error));
                }
                if let Some(p) = alive
                    && slot.running < MAX_CONCURRENT
                {
                    slot.running += 1;
                    return Ok((p, slot.serial, slot.entry.settings.clone()));
                }
                slot.wake.clone()
            };
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NO_ANSWER.into());
            }
            let _ = tokio::time::timeout(left.min(Duration::from_secs(1)), wake.notified()).await;
        }
    }

    /// Starts the version the Gasho server asked for, unless it runs, is starting, or failed.
    async fn ensure(self: &Arc<Self>, id: String) {
        let (hash, serial) = {
            let inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get(&id) else { return };
            let hash = slot.entry.hash.clone();
            if !slot.entry.run || !self.opts.enabled || inner.closed {
                return;
            }
            if slot.proc.as_ref().is_some_and(|p| p.alive() && p.hash == hash) {
                return;
            }
            if slot.starting.as_ref().is_some_and(|p| p.hash == hash)
                || slot.failed.as_ref().is_some_and(|f| f.hash == hash)
            {
                return;
            }
            (hash, slot.serial)
        };
        // The plugin's id is checked by the Gasho server (letters, digits and "-"), so it can name a folder.
        let data_dir = self.opts.data_dir.join(&id);
        let file = match self.code_file(&id, &hash).await {
            Ok(f) => make_private_dir(&data_dir).await.map(|()| f),
            Err(e) => Err(e),
        };
        let file = match file {
            Ok(f) => f,
            Err(error) => {
                self.fail_early(&id, serial, &hash, error);
                return;
            }
        };
        let (events_tx, events) = mpsc::unbounded_channel();
        let init = Init {
            machine: self.opts.machine.clone(),
            settings: serde_json::Map::new(),
            local: LocalWire {
                folders: (self.opts.folders)(),
                data_dir: data_dir.to_string_lossy().into_owned(),
            },
        };
        let (proc, before) = {
            let mut inner = self.inner.lock().unwrap();
            let closed = inner.closed;
            let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.serial == serial) else {
                return;
            };
            if closed
                || slot.entry.hash != hash
                || !slot.entry.run
                || slot.starting.as_ref().is_some_and(|p| p.hash == hash)
            {
                return;
            }
            let init = Init {
                settings: slot.entry.settings.clone(),
                ..init
            };
            let proc = match HostProcess::start(
                &id,
                &hash,
                &file,
                init,
                self.opts.github.clone(),
                self.opts.run.clone(),
                events_tx,
            ) {
                Ok(p) => p,
                Err(error) => {
                    drop(inner);
                    self.fail_early(&id, serial, &hash, error);
                    return;
                }
            };
            (proc.clone(), slot.starting.replace(proc))
        };
        // From its start already (what it watches, as it starts).
        self.listen(&id, serial, &proc, events);
        if let Some(b) = before {
            tokio::spawn(async move { b.stop().await });
        }
        let ready = proc.ready().await;
        let mut inner = self.inner.lock().unwrap();
        let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.serial == serial) else {
            drop(inner);
            tokio::spawn(async move { proc.stop().await });
            return;
        };
        if let Err(error) = ready {
            let p = proc.clone();
            tokio::spawn(async move { p.stop().await });
            if same(&slot.starting, &proc) {
                slot.starting = None;
            }
            if slot.entry.hash == hash {
                let error = cut(&error);
                log!("plugin {id}: version {hash} did not start: {}", aside(error));
                slot.failed = Some(Failed {
                    hash: hash.clone(),
                    error: error.into(),
                    retry: false,
                });
            }
            slot.wake.notify_waiters();
            drop(inner);
            self.status(false);
            return;
        }
        if !same(&slot.starting, &proc) || slot.entry.hash != hash || !slot.entry.run {
            // Not asked for any more: forgotten, so that it is started when it is asked for again.
            if same(&slot.starting, &proc) {
                slot.starting = None;
            }
            drop(inner);
            tokio::spawn(async move { proc.stop().await });
            return;
        }
        slot.starting = None;
        let old = slot.proc.replace(proc);
        slot.failed = None;
        match &old {
            Some(o) => log!("plugin {id}: version {hash} runs (replacing {})", o.hash),
            None => log!("plugin {id}: version {hash} runs"),
        }
        slot.wake.notify_waiters();
        drop(inner);
        if let Some(o) = old {
            tokio::spawn(async move { o.retire().await });
        }
        self.status(false);
    }

    /// It failed before a process started: tried again with the next list.
    fn fail_early(&self, id: &str, serial: u64, hash: &str, error: String) {
        let error = cut(&error);
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(slot) = inner
                .slots
                .get_mut(id)
                .filter(|s| s.serial == serial && s.entry.hash == hash)
            {
                log!(
                    "plugin {id}: version {hash} cannot start: {error}",
                    error = aside(error)
                );
                slot.failed = Some(Failed {
                    hash: hash.into(),
                    error: error.into(),
                    retry: true,
                });
                slot.wake.notify_waiters();
            }
        }
        self.status(false);
    }

    /// Hears what a process tells: its events, and its end.
    fn listen(
        self: &Arc<Self>,
        id: &str,
        serial: u64,
        proc: &Arc<HostProcess>,
        mut events: mpsc::UnboundedReceiver<HostEvent>,
    ) {
        let me = self.clone();
        let (id, proc) = (id.to_string(), proc.clone());
        tokio::spawn(async move {
            while let Some(e) = events.recv().await {
                match e {
                    HostEvent::Event { topic, data, retain } => me.event(&id, serial, &proc, topic, data, retain),
                    HostEvent::Exit(code) => {
                        me.ended(&id, serial, &proc, code);
                        break;
                    }
                }
            }
        });
    }

    /// The process taking the calls ended by itself: started again after a while, unless it ends too often.
    fn ended(self: &Arc<Self>, id: &str, serial: u64, proc: &Arc<HostProcess>, code: Option<i32>) {
        {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
                return;
            };
            if !same(&slot.proc, proc) {
                return;
            }
            slot.proc = None;
            log!(
                "plugin {id}: its process ended (exit code {})",
                code.map_or("null".into(), |c| c.to_string())
            );
            let now = Instant::now();
            slot.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            slot.crashes.push(now);
            if slot.crashes.len() >= MAX_CRASHES {
                slot.failed = Some(Failed {
                    hash: proc.hash.clone(),
                    error: TOO_MANY_CRASHES.into(),
                    retry: false,
                });
                slot.wake.notify_waiters();
            } else {
                if let Some(r) = slot.restart.take() {
                    r.abort();
                }
                let backoff = slot.backoff;
                slot.backoff = (slot.backoff * 2).min(MAX_BACKOFF);
                let me = self.clone();
                let id = id.to_string();
                slot.restart = Some(tokio::spawn(async move {
                    tokio::time::sleep(backoff).await;
                    if let Some(slot) = me
                        .inner
                        .lock()
                        .unwrap()
                        .slots
                        .get_mut(&id)
                        .filter(|s| s.serial == serial)
                    {
                        slot.restart = None;
                    }
                    me.ensure(id).await;
                }));
            }
        }
        self.status(false);
    }

    /// Stops what a plugin runs and waits for; returns the processes to end.
    fn halt(inner: &mut Inner, id: &str) -> Vec<Arc<HostProcess>> {
        // Forgets the events of the plugin waiting for their turn.
        inner.topics.retain(|(plugin, _), t| {
            if plugin != id {
                return true;
            }
            if let Some(timer) = t.timer.take() {
                timer.abort();
            }
            false
        });
        let Some(slot) = inner.slots.get_mut(id) else {
            return Vec::new();
        };
        if let Some(r) = slot.restart.take() {
            r.abort();
        }
        slot.backoff = BACKOFF;
        let procs = [slot.proc.take(), slot.starting.take()].into_iter().flatten().collect();
        slot.wake.notify_waiters();
        procs
    }

    /// The daemon part's code in the cache, asked of the Gasho server when it is not there yet.
    async fn code_file(self: &Arc<Self>, id: &str, hash: &str) -> Result<PathBuf, String> {
        let key = (id.to_string(), hash.to_string());
        let fetch = {
            let mut inner = self.inner.lock().unwrap();
            match inner.fetching.get(&key) {
                Some(f) => f.clone(),
                None => {
                    let me = self.clone();
                    let k = key.clone();
                    let task = tokio::spawn(async move {
                        let r = me.fetch_code(&k.0, &k.1).await;
                        me.inner.lock().unwrap().fetching.remove(&k);
                        r
                    });
                    let f = async move { task.await.unwrap_or_else(|e| Err(e.to_string())) }
                        .boxed()
                        .shared();
                    inner.fetching.insert(key, f.clone());
                    f
                }
            }
        };
        fetch.await
    }

    async fn fetch_code(&self, id: &str, hash: &str) -> Result<PathBuf, String> {
        if !valid(id, hash) {
            return Err(BAD_PLUGIN.into());
        }
        let file = self.opts.cache_dir.join(id).join(hash).join("daemon.mjs");
        if tokio::fs::try_exists(&file).await.unwrap_or(false) {
            return Ok(file);
        }
        let (tx, mut rx) = oneshot::channel();
        let ask_again = Arc::new(Notify::new());
        let key = (id.to_string(), hash.to_string());
        self.inner.lock().unwrap().code.insert(
            key.clone(),
            CodeWaiter {
                answer: tx,
                ask_again: ask_again.clone(),
            },
        );
        let code = loop {
            (self.opts.send)(DaemonToHub::PluginCodeGet {
                hash: hash.into(),
                plugin: id.into(),
            });
            tokio::select! {
                r = &mut rx => break r.unwrap_or_else(|_| Err(NO_CODE.into()))?,
                // Asked again (connected again): the time starts again.
                _ = ask_again.notified() => {}
                _ = tokio::time::sleep(CODE_WAIT) => {
                    self.inner.lock().unwrap().code.remove(&key);
                    return Err(NO_CODE.into());
                }
            }
        };
        let dir = file.parent().unwrap_or(Path::new("/"));
        tokio::fs::create_dir_all(dir).await.map_err(|e| e.to_string())?;
        let tmp = dir.join(format!("daemon.mjs.{}.tmp", std::process::id()));
        tokio::fs::write(&tmp, code).await.map_err(|e| e.to_string())?;
        tokio::fs::rename(&tmp, &file).await.map_err(|e| e.to_string())?;
        prune(&self.opts.cache_dir.join(id), hash).await;
        Ok(file)
    }
}

/// What a daemon part said of a session that stopped, as a notification; none when it said no title.
fn stop_notification(plugin: &str, said: Option<&Value>) -> Option<PluginStopNotification> {
    let title = said?.get("title")?.as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    let body = said
        .and_then(|s| s.get("body"))
        .and_then(Value::as_str)
        .map(|b| js_slice(b.trim(), STOP_BODY_MAX))
        .filter(|b| !b.is_empty());
    Some(PluginStopNotification {
        body,
        plugin: plugin.into(),
        title: js_slice(title, STOP_TITLE_MAX),
    })
}

/// Makes a plugin's own folder (0700).
async fn make_private_dir(dir: &Path) -> Result<(), String> {
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || gasho_os::fs::create_private_dir_all(&dir))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Keeps the code of the newest versions of a plugin.
async fn prune(base: &Path, keep: &str) {
    let Ok(mut rd) = tokio::fs::read_dir(base).await else {
        return;
    };
    let mut versions = Vec::new();
    while let Ok(Some(e)) = rd.next_entry().await {
        let at = e
            .metadata()
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        versions.push((e.file_name(), at));
    }
    versions.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (name, _) in versions.into_iter().skip(KEEP_VERSIONS) {
        if name != keep {
            let _ = tokio::fs::remove_dir_all(base.join(name)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::testing::{ON_SESSION_STOP, fake_gh, fixture, have_node, sdk_with, until};
    use serde_json::json;

    #[test]
    fn plugins_and_versions_that_name_folders() {
        assert!(valid("github-review", "0123456789abcdef"));
        assert!(!valid("G", "0123456789abcdef"));
        assert!(!valid("a", "0123456789abcdef"));
        assert!(!valid("../x", "0123456789abcdef"));
        assert!(!valid("ok", "0123456789ABCDEF"));
        assert!(!valid("ok", "0123"));
    }

    #[test]
    fn what_a_plugin_says_of_a_stop() {
        assert_eq!(stop_notification("p", None), None);
        assert_eq!(stop_notification("p", Some(&json!({"title": "  "}))), None);
        assert_eq!(stop_notification("p", Some(&json!({"title": 5}))), None);
        let long = "あ".repeat(130);
        let n = stop_notification("p", Some(&json!({"title": format!(" {long} "), "body": " b "}))).unwrap();
        assert_eq!(n.title.chars().count(), 120);
        assert_eq!(n.body.as_deref(), Some("b"));
        assert_eq!(n.plugin, "p");
        let n = stop_notification("p", Some(&json!({"title": "t", "body": "  "}))).unwrap();
        assert_eq!(n.body, None);
    }

    struct Probe {
        runner: Arc<PluginRunner>,
        sent: mpsc::UnboundedReceiver<DaemonToHub>,
        dir: tempfile::TempDir,
        /// The events sent, with when.
        events: Vec<(String, Value, Instant)>,
    }

    /// What the components ask of gasho-daemon, here: nothing is there.
    struct NoHost;

    impl crate::wasm_plugins::PartHost for NoHost {
        fn sessions(&self) -> Vec<gasho_wasm_host::core::Session> {
            Vec::new()
        }
        fn activity(&self, _id: &str) -> crate::wasm_plugins::Activity {
            (None, None)
        }
        fn worktrees(&self) -> Vec<gasho_wasm_host::core::Worktree> {
            Vec::new()
        }
        fn folders(&self) -> Vec<String> {
            Vec::new()
        }
        fn program(&self, name: &str) -> String {
            name.into()
        }
        fn command(&self, _m: Value) -> BoxFuture<'static, gasho_protocol::CommandResult> {
            Box::pin(async { serde_json::from_value(json!({"ok": false})).unwrap() })
        }
        fn launch(
            &self,
            _options: gasho_wasm_host::core::LaunchOptions,
        ) -> BoxFuture<'static, gasho_protocol::CommandResult> {
            self.command(Value::Null)
        }
        fn remove_unused(
            &self,
            _options: crate::daemon::plugin_work::RemoveUnused,
        ) -> BoxFuture<'static, Result<gasho_protocol::CommandResult, String>> {
            let r = self.command(Value::Null);
            Box::pin(async { Ok(r.await) })
        }
    }

    const OFFLINE: &str = "offline";

    fn probe(enabled: bool) -> Probe {
        probe_with(enabled, |_| {})
    }

    /// A probe whose messages go to `also` too.
    fn probe_with(enabled: bool, also: impl Fn(DaemonToHub) + Send + Sync + 'static) -> Probe {
        let dir = tempfile::tempdir().unwrap();
        let (tx, sent) = mpsc::unbounded_channel();
        let wasm = crate::wasm_plugins::WasmPlugins::new(crate::wasm_plugins::WasmOptions {
            cache_dir: dir.path().join("wasm"),
            data_dir: dir.path().join("data"),
            machine: MachineWire {
                id: "m".into(),
                name: "host".into(),
            },
            send: Arc::new(|_| {}),
            fetch: Arc::new(|_, _| Box::pin(async { Err(OFFLINE.to_string()) })),
            host: Arc::new(NoHost),
            github: Arc::new(GitHubProxy::new(fake_gh(dir.path()))),
            attachments: crate::wasm_plugins::Attachments::new(Arc::new(GitHubProxy::new("gh".into()))),
            assets: crate::wasm_plugins::Assets::new(dir.path().join("images")),
            changed: Arc::new(|| {}),
        });
        let runner = PluginRunner::new(PluginOptions {
            cache_dir: dir.path().join("cache"),
            data_dir: dir.path().join("data"),
            machine: MachineWire {
                id: "m".into(),
                name: "host".into(),
            },
            send: Arc::new(move |m: DaemonToHub| {
                let _ = tx.send(m.clone());
                also(m);
            }),
            session: Arc::new(|id| {
                Box::pin(async move {
                    (id == "s1").then(|| SessionWire {
                        agent: None,
                        cwd: "/w".into(),
                        git_branch: None,
                        github: None,
                        managed: true,
                        name: None,
                        repos: Vec::new(),
                        run: None,
                        session_id: id,
                    })
                })
            }),
            folders: Arc::new(|| vec!["/f".into()]),
            github: Arc::new(GitHubProxy::new(fake_gh(dir.path()))),
            run: crate::plugin_host::testing::no_runs(),
            enabled,
            wasm: Some(wasm),
        });
        Probe {
            runner,
            sent,
            dir,
            events: Vec::new(),
        }
    }

    fn with_component(hash: &str, sha: &str) -> DaemonPluginEntry {
        DaemonPluginEntry {
            wasm: Some(gasho_protocol::DaemonPluginWasm {
                api: "2.0".into(),
                commands: None,
                components: vec![gasho_protocol::PluginComponent {
                    part: gasho_protocol::PluginPartKind::Daemon,
                    sha256: sha.into(),
                    size: 10_i64.into(),
                }],
                permissions: None,
            }),
            ..entry(hash)
        }
    }

    // 4rtofl/Gasho.Daemon#343: with no Beta feature to enable, a plugin with a component runs it (here it cannot be
    // got, so it fails with why) and plugin.status says the plugin API 2 served. A component of a plugin API 2 this
    // gasho-daemon does not serve is not run, and with GASHO_PLUGINS=none nothing runs: daemon.js, as before.
    #[tokio::test]
    async fn the_component_runs_in_place_of_daemon_js_with_no_beta_feature() {
        let mut p = probe(true);
        let sha = "a".repeat(64);
        p.runner.update(vec![with_component("0123456789abcdef", &sha)]);
        crate::plugin_host::testing::until(|| {
            p.runner
                .opts
                .wasm
                .as_ref()
                .unwrap()
                .status()
                .first()
                .is_some_and(|s| s.error.as_deref() == Some(OFFLINE))
        })
        .await;
        p.runner.status(true);
        let st = last_status(&mut p.sent).await;
        assert_eq!(st["wasmApi"], gasho_wasm_host::API);
        let plugins = st["plugins"].as_array().unwrap();
        assert_eq!(plugins.len(), 1, "{st}");
        assert_eq!(
            (
                plugins[0]["sha256"].clone(),
                plugins[0]["state"].clone(),
                plugins[0]["error"].clone()
            ),
            (json!(sha), json!("failed"), json!(OFFLINE))
        );
        // A component of a plugin API 2 this gasho-daemon does not serve is not run: daemon.js is.
        let mut newer = with_component("0123456789abcdef", &sha);
        newer.wasm.as_mut().unwrap().api = "2.99".into();
        p.runner.update(vec![newer]);
        p.runner.status(true);
        let st = last_status(&mut p.sent).await;
        assert_eq!(st["plugins"][0]["sha256"], Value::Null, "{st}");

        // With GASHO_PLUGINS=none, no component runs, and no plugin API 2 is said.
        let mut none = probe(false);
        none.runner.update(vec![with_component("0123456789abcdef", &sha)]);
        none.runner.status(true);
        let st = last_status(&mut none.sent).await;
        assert_eq!(st["wasmApi"], Value::Null, "{st}");
        assert!(none.runner.opts.wasm.as_ref().unwrap().status().is_empty(), "{st}");
    }

    /// The last plugin.status sent so far (waiting for one when none was).
    async fn last_status(sent: &mut mpsc::UnboundedReceiver<DaemonToHub>) -> Value {
        let mut last = None;
        loop {
            while let Ok(m) = sent.try_recv() {
                if matches!(m, DaemonToHub::PluginStatus { .. }) {
                    last = Some(serde_json::to_value(m).unwrap());
                }
            }
            if let Some(l) = last {
                return l;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn entry(hash: &str) -> DaemonPluginEntry {
        DaemonPluginEntry {
            hash: hash.into(),
            id: "probe".into(),
            run: true,
            session_stop: Some(true),
            settings: serde_json::Map::new(),
            shared: Default::default(),
            wasm: None,
        }
    }

    const V1: &str = "0000000000000001";
    const V2: &str = "0000000000000002";
    const OLD: &str = "00000000000000ff";

    impl Probe {
        /// The next message sent that `f` picks, for at most 10 s; the others are passed over.
        async fn next<T>(&mut self, mut f: impl FnMut(DaemonToHub) -> Option<T>) -> T {
            let until = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let m = tokio::time::timeout_at(until, self.sent.recv())
                    .await
                    .expect("nothing within 10 s")
                    .expect("the channel ended");
                if let DaemonToHub::PluginEvent { topic, data, .. } = &m {
                    self.events
                        .push((topic.clone(), data.clone().unwrap_or_default(), Instant::now()));
                }
                if let Some(t) = f(m) {
                    return t;
                }
            }
        }

        async fn status(&mut self, state: DaemonPluginStatusState) -> DaemonPluginStatus {
            self.next(|m| match m {
                DaemonToHub::PluginStatus { plugins, .. } => plugins.into_iter().find(|p| p.state == state),
                _ => None,
            })
            .await
        }

        /// Hands over the code of version `hash` once it is asked for.
        async fn give(&mut self, hash: &str, file: &str) {
            self.give_code(hash, std::fs::read_to_string(fixture(file)).unwrap())
                .await;
        }

        /// Hands over `code` as version `hash` once it is asked for.
        async fn give_code(&mut self, hash: &str, code: String) {
            let h = hash.to_string();
            self.next(|m| matches!(&m, DaemonToHub::PluginCodeGet { hash, .. } if *hash == h).then_some(()))
                .await;
            self.runner.on_code("probe".into(), hash.into(), Some(code), None);
        }

        async fn call(
            &mut self,
            method: &str,
            session: Option<&str>,
            params: Option<Value>,
        ) -> (Option<Value>, Option<String>) {
            let r = self.runner.clone();
            let (m, s) = (method.to_string(), session.map(str::to_string));
            tokio::spawn(async move {
                r.request("r1".into(), "probe".into(), s, m, params, 10_000, false, "app")
                    .await
            });
            self.next(|m| match m {
                DaemonToHub::PluginResponse { result, error, .. } => Some((result, error)),
                _ => None,
            })
            .await
        }
    }

    #[tokio::test]
    async fn runs_reloads_restarts_and_stops_a_daemon_part() {
        if !have_node() {
            return;
        }
        let mut p = probe(true);
        p.runner.update(vec![entry(V1)]);
        p.give(V1, "daemon-sdk-1.32.0.mjs").await;
        let s = p.status(DaemonPluginStatusState::Running).await;
        assert_eq!(s.hash.as_deref(), Some(V1));
        assert!(p.dir.path().join("cache/probe").join(V1).join("daemon.mjs").exists());

        // A call, and one about a session.
        let (r, e) = p.call("echo", None, Some(json!({"x": 1}))).await;
        assert_eq!((r.unwrap()["params"].clone(), e), (json!({"x": 1}), None));
        let (r, _) = p.call("echo", Some("s1"), None).await;
        assert_eq!(r.unwrap()["session"]["cwd"], json!("/w"));
        assert_eq!(p.call("echo", Some("s9"), None).await, (None, Some(NO_SESSION.into())));
        assert_eq!(p.call("crash", None, None).await, (None, Some(FAILED.into())));
        assert_eq!(p.call("fail", None, None).await, (None, Some("not like this".into())));

        // What the plugins say of a session that stopped.
        assert!(p.runner.hears_session_stop());
        let n = p.runner.session_stop("s1").await.unwrap();
        assert_eq!(
            (n.plugin.as_str(), n.title.as_str(), n.body.as_deref()),
            ("probe", "done s1", Some("/w"))
        );
        assert_eq!(p.runner.session_stop("s9").await, None);

        // Events: at most one a second for each topic, the last of those in between.
        for n in 1..=3 {
            p.call("emit", None, Some(json!({"topic": "t", "data": n}))).await;
        }
        let topic_t = |p: &Probe| -> Vec<(Value, Instant)> {
            p.events
                .iter()
                .filter(|e| e.0 == "t")
                .map(|e| (e.1.clone(), e.2))
                .collect()
        };
        while topic_t(&p).last().map(|e| &e.0) != Some(&json!(3)) {
            p.next(|m| matches!(m, DaemonToHub::PluginEvent { .. }).then_some(()))
                .await;
        }
        let seen = topic_t(&p);
        assert_eq!(
            seen.iter().map(|e| e.0.clone()).collect::<Vec<_>>(),
            vec![json!(1), json!(3)]
        );
        let apart = seen[1].1.duration_since(seen[0].1);
        assert!(apart >= Duration::from_millis(900), "{apart:?}");

        // A new version replaces the old one (hot reload).
        p.runner.update(vec![entry(V2)]);
        p.give(V2, "daemon-sdk-1.32.0.mjs").await;
        let s = p.status(DaemonPluginStatusState::Running).await;
        assert_eq!(s.hash.as_deref(), Some(V2));

        // One that ends by itself is started again.
        assert_eq!(p.call("exit", None, None).await.0, Some(json!("exiting")));
        p.status(DaemonPluginStatusState::Stopped).await;
        let s = p.status(DaemonPluginStatusState::Running).await;
        assert_eq!(s.hash.as_deref(), Some(V2));

        // A daemon.js of an older SDK fails with its reason; the version before goes on taking the calls.
        p.runner.update(vec![entry(OLD)]);
        p.give(OLD, "daemon-sdk-1.31.0.mjs").await;
        let s = p.status(DaemonPluginStatusState::Failed).await;
        assert_eq!(s.error.as_deref(), Some(crate::plugin_host::OLD_SDK));

        // gasho-daemon stops: the daemon part runs its `stop`.
        let stopped = p.dir.path().join("data/probe/stopped");
        let _ = std::fs::remove_file(&stopped);
        let at = Instant::now();
        p.runner.stop_all().await;
        assert!(stopped.exists());
        assert!(at.elapsed() < Duration::from_secs(5));
    }

    // 4rtofl/Gasho.Daemon#456, 2: the SDK says so itself past 15 MB, and it is not said again; gasho-daemon does for a
    // daemon.js whose SDK does not.
    #[tokio::test]
    async fn an_answer_of_a_daemon_js_too_large_for_the_gasho_server_is_an_error_said_once() {
        if !have_node() {
            return;
        }
        let (hub, mut out) = crate::hub_client::connected();
        let mut p = probe_with(true, move |m| hub.send(m));
        let checks = sdk_with(
            "nothing: () => void 0,",
            "nothing: () => \"x\".repeat(17 * 1024 * 1024),",
        );
        const LIMIT: &str = "var MAX_RESULT_BYTES = 15728640;";
        assert!(checks.contains(LIMIT));
        let does_not = checks.replace(LIMIT, "var MAX_RESULT_BYTES = Infinity;");
        for (version, code, said) in [
            (V1, checks, "nothing の答えが大きすぎます（JSON にして 15MB まで）。"),
            (V2, does_not, crate::hub_client::ANSWER_TOO_LARGE),
        ] {
            p.runner.update(vec![entry(version)]);
            p.give_code(version, code).await;
            p.next(|m| match m {
                DaemonToHub::PluginStatus { plugins, .. } => plugins
                    .into_iter()
                    .find(|s| s.state == DaemonPluginStatusState::Running && s.hash.as_deref() == Some(version)),
                _ => None,
            })
            .await;
            p.call("nothing", None, None).await;
            let sent = loop {
                let text = out.recv().await.unwrap();
                if text.contains(r#""type":"plugin.response""#) {
                    break text;
                }
            };
            assert!(sent.len() < 1000, "{}", sent.len());
            assert_eq!(
                serde_json::from_str::<Value>(&sent).unwrap(),
                json!({"type": "plugin.response", "requestId": "r1", "error": said})
            );
        }
        // The daemon part goes on.
        assert_eq!(p.call("echo", None, Some(json!(1))).await.0.unwrap()["params"], 1);
    }

    // 4rtofl/Gasho.Epic#1652: the version that runs is asked for again while a new one starts, and goes on running; the new
    // one, asked for again after that, starts.
    #[tokio::test]
    async fn a_version_taken_back_while_it_started_starts_when_it_is_asked_for_again() {
        if !have_node() {
            return;
        }
        let mut p = probe(true);
        p.runner.update(vec![entry(V1)]);
        p.give(V1, "daemon-sdk-1.32.0.mjs").await;
        p.status(DaemonPluginStatusState::Running).await;

        // The new version starts once the file "go" is in its data-dir.
        const START: &str = "\t\tdataDir$1 = ctx.dataDir;\n";
        let held = format!(
            "{START}\t\tfs.writeFileSync(path.join(dataDir$1, \"starting\"), \"\");\n\
             \t\twhile (!fs.existsSync(path.join(dataDir$1, \"go\"))) await new Promise((r) => setTimeout(r, 20));\n"
        );
        p.runner.update(vec![entry(V2)]);
        p.give_code(V2, sdk_with(START, &held)).await;
        let data_dir = p.dir.path().join("data/probe");
        until(|| data_dir.join("starting").exists()).await;
        p.runner.update(vec![entry(V1)]);
        std::fs::write(data_dir.join("go"), "").unwrap();
        // It has started, and is stopped: it is not asked for any more.
        until(|| data_dir.join("stopped").exists()).await;
        assert_eq!(p.call("echo", None, Some(json!(1))).await.0.unwrap()["params"], 1);

        p.runner.update(vec![entry(V2)]);
        p.next(|m| match m {
            DaemonToHub::PluginStatus { plugins, .. } => plugins
                .into_iter()
                .find(|s| s.state == DaemonPluginStatusState::Running && s.hash.as_deref() == Some(V2)),
            _ => None,
        })
        .await;
        p.runner.stop_all().await;
    }

    /// A probe whose daemon part runs `on_session_stop` in place of its own onSessionStop.
    async fn stopping_with(on_session_stop: &str) -> Probe {
        let mut p = probe(true);
        p.runner.update(vec![entry(V1)]);
        p.give_code(V1, sdk_with(ON_SESSION_STOP, on_session_stop)).await;
        p.status(DaemonPluginStatusState::Running).await;
        p
    }

    // plugins.test.ts:214
    #[tokio::test]
    async fn on_session_stops_long_notification_is_cut_before_it_goes_to_the_gasho_server() {
        if !have_node() {
            return;
        }
        let p = stopping_with(
            "\tonSessionStop: () => ({ title: \"  \" + \"長\".repeat(1000), body: \"本\".repeat(1000) }),\n",
        )
        .await;
        assert_eq!(
            p.runner.session_stop("s1").await,
            Some(PluginStopNotification {
                body: Some("本".repeat(STOP_BODY_MAX)),
                plugin: "probe".into(),
                title: "長".repeat(STOP_TITLE_MAX),
            })
        );
        p.runner.stop_all().await;
    }

    // plugins.test.ts:225
    #[tokio::test]
    async fn on_session_stop_that_does_not_answer_in_time_leaves_gashos_own_notification() {
        if !have_node() {
            return;
        }
        let p = stopping_with(
            "\tonSessionStop: (ctx) => new Promise((r) => ctx.signal.addEventListener(\"abort\", () => r({ title: \"遅い\" }))),\n",
        )
        .await;
        let from = Instant::now();
        assert_eq!(p.runner.session_stop("s1").await, None);
        assert!(from.elapsed() < SESSION_STOP + Duration::from_secs(1));
        p.runner.stop_all().await;
    }

    #[tokio::test]
    async fn turned_off_by_gasho_plugins_none() {
        let mut p = probe(false);
        p.runner.update(vec![entry(V1)]);
        let s = p.status(DaemonPluginStatusState::Off).await;
        assert_eq!(s.id, "probe");
        assert_eq!(p.call("echo", None, None).await, (None, Some(NOT_HERE.into())));
    }

    // 4rtofl/Gasho.Daemon#487, 2: a daemon.js that fails with an error larger than a message may be does not keep the
    // state of the other plugins from the Gasho server.
    #[tokio::test]
    async fn a_long_error_of_daemon_js_leaves_plugin_status_with_every_plugin() {
        if !have_node() {
            return;
        }
        let (hub, mut out) = crate::hub_client::connected();
        let mut p = probe_with(true, move |m| hub.send(m));
        p.runner.update(vec![entry(V1)]);
        p.give(V1, "daemon-sdk-1.32.0.mjs").await;
        p.status(DaemonPluginStatusState::Running).await;

        let mut bad = entry(V2);
        bad.id = "bad".into();
        bad.settings.insert("failStart".into(), json!(true));
        p.runner.update(vec![entry(V1), bad]);
        p.next(|m| matches!(&m, DaemonToHub::PluginCodeGet { hash, .. } if hash == V2).then_some(()))
            .await;
        let code = sdk_with("\"start failed\"", "\"x\".repeat(17 * 1024 * 1024)");
        // It ends soon after it has told why: later here, for a slow machine to have read all of it.
        const END: &str = "setTimeout(() => process.exit(1), 100);";
        assert!(code.contains(END));
        let code = code.replace(END, "setTimeout(() => process.exit(1), 60000);");
        p.runner.on_code("bad".into(), V2.into(), Some(code), None);
        let (failed, runs) = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let m: Value = serde_json::from_str(&out.recv().await.unwrap()).unwrap();
                let of = |id: &str| m["plugins"].as_array()?.iter().find(|p| p["id"] == id).cloned();
                if m["type"] == "plugin.status"
                    && let (Some(bad), Some(probe)) = (of("bad"), of("probe"))
                    && bad["state"] == "failed"
                {
                    return (bad, probe);
                }
            }
        })
        .await
        .expect("no plugin.status says that it failed");
        assert_eq!(failed["error"].as_str().unwrap(), "x".repeat(2000));
        assert_eq!(runs["state"], "running");
        p.runner.stop_all().await;
    }

    #[tokio::test]
    async fn code_not_handed_over_is_a_failure_tried_again() {
        let mut p = probe(true);
        p.runner.update(vec![entry(V1)]);
        p.next(|m| matches!(m, DaemonToHub::PluginCodeGet { .. }).then_some(()))
            .await;
        p.runner.on_code("probe".into(), V1.into(), None, Some("gone".into()));
        let s = p.status(DaemonPluginStatusState::Failed).await;
        assert_eq!(s.error.as_deref(), Some("gone"));
        assert_eq!(
            p.call("echo", None, None).await,
            (None, Some("このプラグインを動かせません：gone".into()))
        );
        // The next list asks again.
        p.runner.update(vec![entry(V1)]);
        p.next(|m| matches!(m, DaemonToHub::PluginCodeGet { .. }).then_some(()))
            .await;
    }
}
