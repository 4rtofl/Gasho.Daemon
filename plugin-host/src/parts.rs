// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The hub parts that run, one store each (512 MB at most, its code stopped by the epoch when it runs too long, its WASI
// only its data-dir: gasho-wasm-host), as gasho-daemon runs the daemon parts (its wasm_plugins.rs). gasho-hub starts
// one with plugin.start, which names its component's file and SHA-256; it is read, checked, compiled (or its compiled
// code loaded from the cache) and started: lifecycle.init, then lifecycle.run. A plugin.start of another SHA-256 starts
// the new version beside the old one, which takes the calls until the new one runs and then answers those it took (for
// at most DRAIN) before it is stopped. A part that traps (past a limit, or a bug of its own) is failed with why and
// started again later; the others go on.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;
use gasho_protocol::{DaemonPluginStatus, DaemonPluginStatusState, PluginHostToHub};
use gasho_wasm_host::bindings::hub::HubPlugin;
use gasho_wasm_host::bindings::import::parts::{Tree, UiEvent};
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::cache::{self, ComponentCache};
use gasho_wasm_host::core::{CallContext, Core, Screen, Session, ViewContext, Worktree};
use gasho_wasm_host::engine::HostEngine;
use gasho_wasm_host::tree;
use gasho_wasm_host::wasmtime::component::{Accessor, Linker, ResourceAny};
use gasho_wasm_host::wasmtime::{self, Store};
use gasho_wasm_host::watch::{
    COPIED_TOO_MUCH, HANDLE_LIMIT, MEMORY_EXCEEDED, RENDER_LIMIT, TIMED_OUT, Watch, copied_too_much,
};
use serde_json::{Map, Value};
use tokio::sync::{Notify, OnceCell, mpsc, oneshot};

use crate::imports::{self, PartCtx, PartState};
use crate::log;
use crate::world::World;

/// A part that ends this many times within the window is not started again (until a plugin.start changes it).
const MAX_CRASHES: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
const BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long `stop` may take.
const STOP: Duration = Duration::from_secs(5);
/// How long an old version keeps answering the calls it took, once a new one runs.
const DRAIN: Duration = Duration::from_secs(130);
/// How long a view's render and contributions may take, and a handler: gasho-hub waits a little longer.
const RENDER_WAIT: Duration = Duration::from_secs(10);
const EVENT_WAIT: Duration = Duration::from_secs(61);
/// The most a component may be, in bytes.
const MAX_COMPONENT: u64 = 64 << 20;

pub const NOT_RUNNING: &str = "このプラグインの hub part は動いていません。";
pub const NO_VIEW: &str = "この view はありません。開き直してください。";
pub const STOPPED: &str = "プラグインが止まりました。";
const TOO_MANY_CRASHES: &str = "10分間に5回止まったので、起動し直すのをやめました。";
/// The most of an error in plugin.status, in characters: gasho-hub keeps no more. plugin.status is of every plugin: the
/// error of one is not to make it too large to send.
const MAX_ERROR: usize = 2000;
const FAILED: &str = "処理に失敗しました。詳しくは、Gasho サーバーのログを見てください。";

/// The engine and the linker of the parts, made once; why not, when they cannot be.
type Built = Result<(Arc<HostEngine>, Arc<Linker<PartState>>), String>;

/// A hub part to run (plugin.start).
#[derive(Clone, Debug)]
pub struct Start {
    pub plugin: String,
    pub version: String,
    pub api: String,
    pub sha256: String,
    pub path: PathBuf,
    pub data_dir: PathBuf,
    pub settings: Map<String, Value>,
    pub shared: Map<String, Value>,
}

/// Why a call failed: for the person (`user`), or to log.
#[derive(Clone, Debug, PartialEq)]
pub struct Fail {
    pub error: String,
    pub user: bool,
}

impl Fail {
    fn user(e: impl Into<String>) -> Self {
        Fail {
            error: e.into(),
            user: true,
        }
    }

    fn of(e: PluginError) -> Self {
        match e {
            PluginError::User(m) => Fail::user(m),
            PluginError::Internal(m) => Fail { error: m, user: false },
        }
    }

    /// What the person sees: an internal failure is logged.
    pub fn visible(&self) -> String {
        if self.user {
            self.error.clone()
        } else {
            log!("plugin: {}", self.error);
            FAILED.into()
        }
    }
}

/// What a daemon part's method returned (daemons.call), or why it failed, for the person.
pub(crate) type DaemonsAnswer = Result<Option<Value>, String>;

type Reply<T> = oneshot::Sender<Result<T, Fail>>;

/// What is asked of a part's store.
enum Req {
    Call {
        method: String,
        params: String,
        context: CallContext,
        limit: Duration,
        reply: Reply<String>,
    },
    Render {
        instance: String,
        view: Box<ViewContext>,
        reply: Reply<Tree>,
    },
    Contributions {
        place: String,
        session: Option<Session>,
        worktree: Option<Worktree>,
        reply: Reply<Tree>,
    },
    Event {
        instance: Option<String>,
        place: Option<String>,
        event: UiEvent,
        reply: Reply<Vec<Value>>,
    },
    Close {
        instance: String,
    },
    Changed {
        what: String,
        key: Option<String>,
    },
    Stop {
        done: oneshot::Sender<()>,
    },
}

/// A part that runs.
struct Part {
    sha256: String,
    tx: mpsc::UnboundedSender<Req>,
    ctx: Arc<PartCtx>,
    /// Why it ended, once it has.
    ended: tokio::sync::watch::Receiver<Option<String>>,
    /// The answers it owes, and what wakes those waiting for none.
    owed: AtomicUsize,
    settled: Notify,
}

/// An answer owed, until it is dropped.
struct Owed<'a>(&'a Part);

impl Drop for Owed<'_> {
    fn drop(&mut self) {
        if self.0.owed.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.settled.notify_waiters();
        }
    }
}

impl Part {
    /// Asks the store; the answer, or why it ended, or a time-out after `wait`.
    async fn ask<T>(&self, make: impl FnOnce(Reply<T>) -> Req, wait: Duration) -> Result<T, Fail> {
        self.owed.fetch_add(1, Ordering::SeqCst);
        let _owed = Owed(self);
        let (reply, answer) = oneshot::channel();
        if self.tx.send(make(reply)).is_err() {
            return Err(self.why().await);
        }
        match tokio::time::timeout(wait, answer).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(self.why().await),
            Err(_) => Err(Fail::user(TIMED_OUT)),
        }
    }

    async fn why(&self) -> Fail {
        let mut ended = self.ended.clone();
        let why = tokio::time::timeout(Duration::from_secs(2), ended.wait_for(Option::is_some))
            .await
            .ok()
            .and_then(|r| r.ok().and_then(|v| v.clone()));
        Fail::user(why.unwrap_or_else(|| STOPPED.into()))
    }

    /// Waits until it owes no answer, for at most `max`.
    async fn drained(&self, max: Duration) {
        let until = Instant::now() + max;
        loop {
            let settled = self.settled.notified();
            if self.owed.load(Ordering::SeqCst) == 0 {
                return;
            }
            if tokio::time::timeout_at(until.into(), settled).await.is_err() {
                return;
            }
        }
    }
}

struct Slot {
    serial: u64,
    start: Start,
    /// The part taking the calls.
    part: Option<Arc<Part>>,
    /// The SHA-256 being started.
    starting: Option<String>,
    /// Why the version `.0` failed; `.2`: it will be started again (after a crash).
    failed: Option<(String, String, bool)>,
    crashes: Vec<Instant>,
    backoff: Duration,
    restart: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    slots: indexmap::IndexMap<String, Slot>,
    serial: u64,
    closed: bool,
    shared_asks: HashMap<String, oneshot::Sender<Option<String>>>,
    daemons_asks: HashMap<String, oneshot::Sender<DaemonsAnswer>>,
    next_ask: u64,
}

pub struct HubParts {
    cache_dir: PathBuf,
    send: Arc<dyn Fn(PluginHostToHub) + Send + Sync>,
    pub world: Arc<Mutex<World>>,
    engine: OnceLock<Built>,
    inner: Mutex<Inner>,
    me: Weak<HubParts>,
}

impl HubParts {
    pub fn new(cache_dir: PathBuf, send: Arc<dyn Fn(PluginHostToHub) + Send + Sync>) -> Arc<Self> {
        Arc::new_cyclic(|me| HubParts {
            cache_dir,
            send,
            world: Arc::new(Mutex::new(World::default())),
            engine: OnceLock::new(),
            inner: Mutex::new(Inner::default()),
            me: me.clone(),
        })
    }

    fn engine(&self) -> Result<(Arc<HostEngine>, Arc<Linker<PartState>>), String> {
        self.engine
            .get_or_init(|| {
                let engine = HostEngine::new().map_err(|e| format!("wasmtime を用意できませんでした：{e:#}"))?;
                let linker =
                    imports::linker(engine.engine()).map_err(|e| format!("wasmtime を用意できませんでした：{e:#}"))?;
                Ok((Arc::new(engine), Arc::new(linker)))
            })
            .clone()
    }

    /// What runs changed: plugin.status, whole.
    fn changed(&self) {
        (self.send)(PluginHostToHub::PluginStatus { plugins: self.status() });
    }

    /// plugin.start: runs the part, or a new version of it, or takes what changed of the one that runs.
    pub fn start(&self, start: Start) {
        let id = start.plugin.clone();
        let serial = {
            let mut inner = self.inner.lock().unwrap();
            if inner.closed {
                return;
            }
            if !inner.slots.contains_key(&id) {
                inner.serial += 1;
                let serial = inner.serial;
                inner.slots.insert(
                    id.clone(),
                    Slot {
                        serial,
                        start: start.clone(),
                        part: None,
                        starting: None,
                        failed: None,
                        crashes: Vec::new(),
                        backoff: BACKOFF,
                        restart: None,
                    },
                );
            }
            let slot = inner.slots.get_mut(&id).unwrap();
            let mut was = std::mem::replace(&mut slot.start, start);
            if let Some(p) = slot.part.as_ref().filter(|p| p.sha256 == slot.start.sha256) {
                // Another version was starting: it does not run any more. `was` was for that one, not for the one that runs.
                if slot.starting.take().is_some() {
                    was.settings = p.ctx.settings.lock().unwrap().clone();
                    was.shared = p.ctx.shared.lock().unwrap().clone();
                }
                Self::tell(p, &was, &slot.start);
                return;
            }
            if slot.starting.as_ref() == Some(&slot.start.sha256) {
                return;
            }
            // A version that failed is not started again by the same plugin.start (it waits for its restart, or for
            // another version).
            if slot.part.is_none() && slot.failed.as_ref().is_some_and(|f| f.0 == slot.start.sha256) {
                return;
            }
            // Another version (or none ran): started anew, with no crashes counted.
            slot.failed = None;
            slot.crashes.clear();
            slot.backoff = BACKOFF;
            if let Some(r) = slot.restart.take() {
                r.abort();
            }
            slot.serial
        };
        self.launch(id, serial);
        self.changed();
    }

    /// Tells a part what changed in its plugin.start: its version, its settings, its shared values.
    fn tell(p: &Part, was: &Start, now: &Start) {
        *p.ctx.version.lock().unwrap() = now.version.clone();
        Self::tell_settings(p, &was.settings, now.settings.clone());
        for (key, value) in changed_keys(&was.shared, &now.shared) {
            Self::tell_shared(p, key, value);
        }
    }

    fn tell_settings(p: &Part, was: &Map<String, Value>, now: Map<String, Value>) {
        if was == &now {
            return;
        }
        *p.ctx.settings.lock().unwrap() = now;
        let _ = p.tx.send(Req::Changed {
            what: "settings".into(),
            key: None,
        });
    }

    fn tell_shared(p: &Part, key: String, value: Option<Value>) {
        {
            let mut shared = p.ctx.shared.lock().unwrap();
            match value {
                Some(v) => shared.insert(key.clone(), v),
                None => shared.remove(&key),
            };
        }
        let _ = p.tx.send(Req::Changed {
            what: "shared".into(),
            key: Some(key),
        });
    }

    /// plugin.settings.
    pub fn settings(&self, plugin: &str, settings: Map<String, Value>) {
        let p = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(plugin) else {
                return;
            };
            slot.start.settings = settings.clone();
            slot.part.clone()
        };
        if let Some(p) = p {
            let was = p.ctx.settings.lock().unwrap().clone();
            Self::tell_settings(&p, &was, settings);
        }
    }

    /// plugin.shared.
    pub fn shared(&self, plugin: &str, key: String, value: Option<Value>) {
        let p = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(plugin) else {
                return;
            };
            match &value {
                Some(v) => slot.start.shared.insert(key.clone(), v.clone()),
                None => slot.start.shared.remove(&key),
            };
            slot.part.clone()
        };
        if let Some(p) = p {
            Self::tell_shared(&p, key, value);
        }
    }

    /// The lists of `daemons` changed: every part is told.
    pub fn changed_all(&self, what: &str) {
        let inner = self.inner.lock().unwrap();
        for p in inner.slots.values().filter_map(|s| s.part.as_ref()) {
            let _ = p.tx.send(Req::Changed {
                what: what.into(),
                key: None,
            });
        }
    }

    /// plugin.stop.
    pub fn stop(&self, plugin: &str) {
        let part = {
            let mut inner = self.inner.lock().unwrap();
            let Some(mut slot) = inner.slots.shift_remove(plugin) else {
                return;
            };
            Self::halt(&mut slot)
        };
        if let Some(p) = part {
            tokio::spawn(async move { Self::stop_part(&p).await });
        }
        self.changed();
    }

    /// Takes the part off its slot (to stop it).
    fn halt(slot: &mut Slot) -> Option<Arc<Part>> {
        if let Some(r) = slot.restart.take() {
            r.abort();
        }
        slot.starting = None;
        slot.part.take()
    }

    async fn stop_part(p: &Part) {
        let (done, wait) = oneshot::channel();
        if p.tx.send(Req::Stop { done }).is_ok() {
            let _ = tokio::time::timeout(STOP + Duration::from_secs(1), wait).await;
        }
    }

    /// An old version: it answers what it owes, then stops.
    fn retire(p: Arc<Part>) {
        tokio::spawn(async move {
            p.drained(DRAIN).await;
            Self::stop_part(&p).await;
        });
    }

    fn launch(&self, id: String, serial: u64) {
        let me = self.me.clone();
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.closed {
                return;
            }
            let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.serial == serial) else {
                return;
            };
            slot.starting = Some(slot.start.sha256.clone());
        }
        tokio::spawn(async move {
            let Some(me) = me.upgrade() else { return };
            me.run_slot(id, serial).await;
        });
    }

    /// Reads the component, checks it, and runs it until it ends.
    async fn run_slot(self: &Arc<Self>, id: String, serial: u64) {
        let start = {
            let inner = self.inner.lock().unwrap();
            match inner.slots.get(&id).filter(|s| s.serial == serial) {
                Some(s) => s.start.clone(),
                None => return,
            }
        };
        let sha = start.sha256.clone();
        let started = match self.instantiate(&start).await {
            Ok(s) => s,
            Err(e) => return self.fail(&id, serial, &sha, &e),
        };
        let (part, run) = started;
        let part = Arc::new(part);
        let old = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner
                .slots
                .get_mut(&id)
                .filter(|s| s.serial == serial && s.starting.as_ref() == Some(&sha))
            else {
                drop(inner);
                tokio::spawn(async move { Self::stop_part(&part).await });
                return;
            };
            slot.starting = None;
            slot.failed = None;
            // What `start`, `settings` and `shared` changed while it was starting is only in the slot: told in the same
            // lock, so that none is missed.
            Self::tell(&part, &start, &slot.start);
            slot.part.replace(part.clone())
        };
        if let Some(old) = old {
            Self::retire(old);
        }
        log!("plugin {id}: its hub part {} runs", &sha[..12.min(sha.len())]);
        self.changed();
        let why = run.await;
        self.ended(&id, serial, &part, why);
    }

    /// The component's bytes, read from its file and checked.
    async fn component_bytes(path: PathBuf, sha: String) -> Result<Vec<u8>, String> {
        if !cache::is_sha256(&sha) {
            return Err(cache::SHA256_MISMATCH.into());
        }
        if !path.is_absolute() {
            return Err(format!("component のパスが絶対パスではありません：{}", path.display()));
        }
        tokio::task::spawn_blocking(move || {
            let size = std::fs::metadata(&path)
                .map_err(|e| format!("component を読めませんでした：{}: {e}", path.display()))?
                .len();
            if size > MAX_COMPONENT {
                return Err(format!("component が大きすぎます（{size} バイト）。"));
            }
            let bytes =
                std::fs::read(&path).map_err(|e| format!("component を読めませんでした：{}: {e}", path.display()))?;
            cache::verify(&bytes, &sha).map_err(|e| e.to_string())?;
            Ok(bytes)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Compiles (or loads the compiled code of) the component, and starts its store: the part once init answered,
    /// and its run, which gives why it ended.
    async fn instantiate(self: &Arc<Self>, start: &Start) -> Result<(Part, BoxFuture<'static, String>), String> {
        if !gasho_wasm_host::serves(&start.api) {
            return Err(format!(
                "この gasho-plugin-host は plugin API {} の hub part を動かせません（{} まで）。",
                start.api,
                gasho_wasm_host::API
            ));
        }
        if !start.data_dir.is_absolute() {
            return Err(format!(
                "dataDir が絶対パスではありません：{}",
                start.data_dir.display()
            ));
        }
        let (engine, linker) = self.engine()?;
        let bytes = Self::component_bytes(start.path.clone(), start.sha256.clone()).await?;
        // Its compiled code is loaded from there and run as native code: a folder only this user can write in.
        private_cache_dir(&self.cache_dir).await?;
        let component = {
            let (engine, cache, sha) = (
                engine.clone(),
                ComponentCache::new(self.cache_dir.clone()),
                start.sha256.clone(),
            );
            tokio::task::spawn_blocking(move || cache.load(engine.engine(), &sha, &bytes))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("component を読めませんでした：{e:#}"))?
        };
        if component.compiled {
            log!("plugin {}: compiled its hub part", start.plugin);
        }
        make_private_dir(&start.data_dir).await?;
        let ctx = Arc::new(PartCtx {
            id: start.plugin.clone(),
            version: Mutex::new(start.version.clone()),
            settings: Mutex::new(start.settings.clone()),
            shared: Mutex::new(start.shared.clone()),
            views: Arc::default(),
            redraws: imports::redraws(start.plugin.clone(), self.send.clone()),
            data_dir: start.data_dir.clone(),
            world: self.world.clone(),
            send: self.send.clone(),
            parts: self.me.clone(),
        });
        let id = start.plugin.clone();
        let wasi = gasho_wasm_host::sandbox::wasi(
            &start.data_dir,
            Arc::new(move |stream, line| log!("plugin {id} ({stream}): {line}")),
        )
        .map_err(|e| format!("{e:#}"))?;
        let mut store = Store::new(
            engine.engine(),
            PartState {
                core: Core::new(wasi),
                ctx: ctx.clone(),
            },
        );
        let watch = Watch::new();
        watch.install(&mut store, |s: &mut PartState| &mut s.core.limits);
        let exceeded = store.data().core.limits.exceeded();
        let instance = linker
            .instantiate_async(&mut store, &component.component)
            .await
            .map_err(|e| format!("component を始められませんでした：{e:#}"))?;
        let guest = HubPlugin::new(&mut store, &instance).map_err(|e| format!("{e:#}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (ended_tx, ended) = tokio::sync::watch::channel(None);
        let (ready_tx, ready) = oneshot::channel();
        let serve = Serve {
            guest,
            watch,
            views: ctx.views.clone(),
            exceeded,
        };
        let (run_tx, run_rx) = oneshot::channel();
        tokio::spawn(async move {
            let why = serve.run(store, rx, ready_tx).await;
            let _ = ended_tx.send(Some(why.clone()));
            let _ = run_tx.send(why);
        });
        // Running once init has answered.
        match ready.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(run_rx.await.unwrap_or_else(|_| STOPPED.into())),
        }
        let part = Part {
            sha256: start.sha256.clone(),
            tx,
            ctx,
            ended,
            owed: AtomicUsize::new(0),
            settled: Notify::new(),
        };
        Ok((
            part,
            Box::pin(async move { run_rx.await.unwrap_or_else(|_| STOPPED.into()) }),
        ))
    }

    fn fail(&self, id: &str, serial: u64, sha: &str, error: &str) {
        let error = cut(error);
        log!("plugin {id}: its hub part does not run: {error}");
        let old = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
                return;
            };
            if slot.starting.as_deref() != Some(sha) {
                return;
            }
            slot.starting = None;
            slot.failed = Some((sha.into(), error.into(), false));
            // The version it was to replace goes too: what runs is what gasho-hub asked for, or nothing.
            slot.part.take()
        };
        if let Some(old) = old {
            Self::retire(old);
        }
        self.changed();
    }

    /// The part ended: failed with why, and started again later, unless it was stopped or replaced.
    fn ended(&self, id: &str, serial: u64, part: &Arc<Part>, why: String) {
        let why = cut(&why);
        let again = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
                return;
            };
            if !slot.part.as_ref().is_some_and(|p| Arc::ptr_eq(p, part)) {
                return;
            }
            slot.part = None;
            let now = Instant::now();
            slot.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            slot.crashes.push(now);
            log!("plugin {id}: its hub part stopped: {why}");
            if slot.crashes.len() >= MAX_CRASHES {
                slot.failed = Some((part.sha256.clone(), format!("{why} {TOO_MANY_CRASHES}"), false));
                false
            } else {
                slot.failed = Some((part.sha256.clone(), why.into(), true));
                true
            }
        };
        if again {
            self.restart_later(id, serial);
        }
        self.changed();
    }

    fn restart_later(&self, id: &str, serial: u64) {
        let me = self.me.clone();
        let mut inner = self.inner.lock().unwrap();
        let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
            return;
        };
        let wait = slot.backoff;
        slot.backoff = (slot.backoff * 2).min(MAX_BACKOFF);
        let id = id.to_string();
        slot.restart = Some(tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(me) = me.upgrade() else { return };
            {
                let mut inner = me.inner.lock().unwrap();
                let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.serial == serial) else {
                    return;
                };
                if slot.part.is_some() || slot.starting.is_some() {
                    return;
                }
                slot.restart = None;
                slot.failed = None;
            }
            me.launch(id, serial);
            me.changed();
        }));
    }

    /// What runs, for plugin.status.
    pub fn status(&self) -> Vec<DaemonPluginStatus> {
        let inner = self.inner.lock().unwrap();
        inner
            .slots
            .values()
            .map(|s| {
                let mut st = DaemonPluginStatus {
                    error: None,
                    hash: None,
                    id: s.start.plugin.clone(),
                    sha256: Some(s.start.sha256.clone()),
                    state: DaemonPluginStatusState::Stopped,
                };
                if let Some(p) = &s.part {
                    st.state = DaemonPluginStatusState::Running;
                    st.sha256 = Some(p.sha256.clone());
                } else if let Some((sha, error, _)) = &s.failed {
                    st.state = DaemonPluginStatusState::Failed;
                    st.error = Some(error.clone());
                    st.sha256 = Some(sha.clone());
                }
                st
            })
            .collect()
    }

    fn part(&self, plugin: &str) -> Result<Arc<Part>, Fail> {
        let inner = self.inner.lock().unwrap();
        let slot = inner.slots.get(plugin).ok_or_else(|| Fail::user(NOT_RUNNING))?;
        if let Some(p) = &slot.part {
            return Ok(p.clone());
        }
        Err(Fail::user(
            slot.failed.as_ref().map_or(NOT_RUNNING.to_string(), |f| f.1.clone()),
        ))
    }

    /// plugin.request: methods.call.
    pub async fn request(
        &self,
        plugin: &str,
        method: String,
        params: Option<Value>,
        context: CallContext,
        timeout: Duration,
    ) -> Result<Option<Value>, Fail> {
        let part = self.part(plugin)?;
        let params = params.unwrap_or(Value::Null).to_string();
        let r = part
            .ask(
                |reply| Req::Call {
                    method,
                    params,
                    context,
                    limit: timeout,
                    reply,
                },
                timeout,
            )
            .await?;
        Ok(serde_json::from_str(&r).ok())
    }

    /// plugin.view.render: the view's tree, checked, as JSON.
    pub async fn render(&self, plugin: &str, instance: String, view: ViewContext) -> Result<Value, String> {
        let part = self.part(plugin).map_err(|f| f.error)?;
        let tree = part
            .ask(
                |reply| Req::Render {
                    instance,
                    view: Box::new(view),
                    reply,
                },
                RENDER_WAIT,
            )
            .await
            .map_err(|f| f.visible())?;
        tree::check(&tree, false)
    }

    /// plugin.view.contributions.
    pub async fn contributions(
        &self,
        plugin: &str,
        place: String,
        session: Option<Session>,
        worktree: Option<Worktree>,
    ) -> Result<Value, String> {
        let part = self.part(plugin).map_err(|f| f.error)?;
        let tree = part
            .ask(
                |reply| Req::Contributions {
                    place,
                    session,
                    worktree,
                    reply,
                },
                RENDER_WAIT,
            )
            .await
            .map_err(|f| f.visible())?;
        tree::check(&tree, true)
    }

    /// plugin.view.event: what the handler asked of the screen.
    pub async fn event(
        &self,
        plugin: &str,
        instance: Option<String>,
        place: Option<String>,
        event: &Value,
    ) -> Result<Vec<Value>, String> {
        let part = self.part(plugin).map_err(|f| f.error)?;
        let event = tree::event_from_json(event)?;
        part.ask(
            |reply| Req::Event {
                instance,
                place,
                event,
                reply,
            },
            EVENT_WAIT,
        )
        .await
        .map_err(|f| f.visible())
    }

    /// plugin.view.close.
    pub fn close(&self, plugin: &str, instance: String) {
        if let Ok(p) = self.part(plugin) {
            let _ = p.tx.send(Req::Close { instance });
        }
    }

    fn next_ask(inner: &mut Inner, kind: &str) -> String {
        inner.next_ask += 1;
        format!("{kind}-{}", inner.next_ask)
    }

    /// A plugin.shared.set to send: its requestId, and the answer (an error, or none).
    pub(crate) fn ask_shared(&self) -> (String, oneshot::Receiver<Option<String>>) {
        let mut inner = self.inner.lock().unwrap();
        let id = Self::next_ask(&mut inner, "shared");
        let (tx, rx) = oneshot::channel();
        inner.shared_asks.insert(id.clone(), tx);
        (id, rx)
    }

    pub(crate) fn forget_shared(&self, request_id: &str) {
        self.inner.lock().unwrap().shared_asks.remove(request_id);
    }

    /// plugin.shared.result.
    pub fn shared_result(&self, request_id: &str, error: Option<String>) {
        if let Some(tx) = self.inner.lock().unwrap().shared_asks.remove(request_id) {
            let _ = tx.send(error);
        }
    }

    /// A daemons.call to send: its requestId, and the answer.
    pub(crate) fn ask_daemons(&self) -> (String, oneshot::Receiver<DaemonsAnswer>) {
        let mut inner = self.inner.lock().unwrap();
        let id = Self::next_ask(&mut inner, "daemons");
        let (tx, rx) = oneshot::channel();
        inner.daemons_asks.insert(id.clone(), tx);
        (id, rx)
    }

    pub(crate) fn forget_daemons(&self, request_id: &str) {
        self.inner.lock().unwrap().daemons_asks.remove(request_id);
    }

    /// daemons.result.
    pub fn daemons_result(&self, request_id: &str, result: Option<Value>, error: Option<String>) {
        if let Some(tx) = self.inner.lock().unwrap().daemons_asks.remove(request_id) {
            let _ = tx.send(match error {
                Some(e) => Err(e),
                None => Ok(result),
            });
        }
    }

    /// Stops every part, as gasho-plugin-host is ending; none starts again.
    pub async fn stop_all(&self) {
        let parts: Vec<Arc<Part>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            inner.slots.values_mut().filter_map(Self::halt).collect()
        };
        futures_util::future::join_all(parts.iter().map(|p| Self::stop_part(p))).await;
    }
}

/// An error as plugin.status has it: MAX_ERROR characters at most.
fn cut(error: &str) -> &str {
    error.char_indices().nth(MAX_ERROR).map_or(error, |(i, _)| &error[..i])
}

/// The keys of `now` whose values are not those of `was`, and those gone: (key, the value now).
fn changed_keys(was: &Map<String, Value>, now: &Map<String, Value>) -> Vec<(String, Option<Value>)> {
    let mut keys: Vec<(String, Option<Value>)> = now
        .iter()
        .filter(|(k, v)| was.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .collect();
    keys.extend(was.keys().filter(|k| !now.contains_key(*k)).map(|k| (k.clone(), None)));
    keys
}

/// The folder of the compiled code: made as make_private_dir makes it; one there already is taken only when it is this
/// user's, and made private if others could enter it.
async fn private_cache_dir(dir: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    make_private_dir(dir).await?;
    let m = std::fs::metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // SAFETY: geteuid has no preconditions.
    if m.uid() != unsafe { libc::geteuid() } {
        return Err(format!("{}: この利用者のフォルダーではありません。", dir.display()));
    }
    if m.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

async fn make_private_dir(dir: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true).mode(0o700);
    let dir = dir.to_path_buf();
    tokio::task::spawn_blocking(move || b.create(&dir).map_err(|e| format!("{}: {e}", dir.display())))
        .await
        .map_err(|e| e.to_string())?
}

/// The views a part has drawn, by instance: empty while the first render makes one. ui-host.invalidate takes only these
/// (imports.rs). The list and each call into a view hold it, and the last to let go of it drops its resource (`let_go`).
pub type Views = Mutex<HashMap<String, Arc<OnceCell<ResourceAny>>>>;

/// Lets go of a view that was closed, or whose call has ended. Its resource cannot be dropped while a call into it is
/// under way: wasmtime answers with an error, and the part would end.
async fn let_go(a: &Accessor<PartState>, view: Arc<OnceCell<ResourceAny>>) -> Result<(), wasmtime::Error> {
    match Arc::into_inner(view).and_then(OnceCell::into_inner) {
        Some(v) => v.resource_drop_concurrent(a).await,
        None => Ok(()),
    }
}

/// A part's store, serving what is asked of it until it is stopped or traps.
struct Serve {
    guest: HubPlugin,
    watch: Watch,
    views: Arc<Views>,
    exceeded: Arc<AtomicBool>,
}

impl Serve {
    /// Why it ended.
    fn why(&self, e: &wasmtime::Error) -> String {
        if self.exceeded.load(Ordering::Relaxed) {
            MEMORY_EXCEEDED.into()
        } else if self.watch.cut() {
            TIMED_OUT.into()
        } else if copied_too_much(e) {
            COPIED_TOO_MUCH.into()
        } else {
            format!("{e:#}")
        }
    }

    async fn run(
        self,
        mut store: Store<PartState>,
        mut rx: mpsc::UnboundedReceiver<Req>,
        ready: oneshot::Sender<Result<(), String>>,
    ) -> String {
        let me = &self;
        let r = store
            .run_concurrent(
                async move |a: &Accessor<PartState>| -> Result<String, wasmtime::Error> {
                    let lifecycle = me.guest.gasho_plugin_lifecycle();
                    {
                        let _g = me.watch.begin(RENDER_LIMIT);
                        match lifecycle.call_init(a).await {
                            Ok(Ok(())) => {
                                let _ = ready.send(Ok(()));
                            }
                            Ok(Err(e)) => {
                                let _ = ready.send(Err(Fail::of(e).error));
                                return Ok(STOPPED.into());
                            }
                            Err(e) => {
                                let _ = ready.send(Err(me.why(&e)));
                                return Err(e);
                            }
                        }
                    }
                    let views = &*me.views;
                    let mut tasks: FuturesUnordered<BoxFuture<'_, Result<(), wasmtime::Error>>> =
                        FuturesUnordered::new();
                    tasks.push(Box::pin(async move {
                        match lifecycle.call_run(a).await? {
                            Ok(()) => {}
                            Err(e) => log!("plugin: run failed: {}", Fail::of(e).error),
                        }
                        Ok(())
                    }));
                    loop {
                        tokio::select! {
                            req = rx.recv() => match req {
                                None => return Ok(STOPPED.into()),
                                Some(Req::Stop { done }) => {
                                    let _g = me.watch.begin(STOP);
                                    let _ = tokio::time::timeout(STOP, lifecycle.call_stop(a)).await;
                                    let _ = done.send(());
                                    return Ok(STOPPED.into());
                                }
                                Some(req) => tasks.push(Box::pin(me.handle(a, views, req))),
                            },
                            Some(r) = tasks.next(), if !tasks.is_empty() => r?,
                        }
                    }
                },
            )
            .await;
        match r {
            Ok(Ok(why)) => why,
            Ok(Err(e)) | Err(e) => self.why(&e),
        }
    }

    async fn handle(&self, a: &Accessor<PartState>, views: &Views, req: Req) -> Result<(), wasmtime::Error> {
        let ui = self.guest.gasho_plugin_ui();
        match req {
            Req::Call {
                method,
                params,
                context,
                limit,
                reply,
            } => {
                let _g = self.watch.begin(limit);
                let context = a.with(|mut s| s.get().core.table.push(context))?;
                match self
                    .guest
                    .gasho_plugin_methods()
                    .call_call(a, method, params, context)
                    .await
                {
                    Ok(r) => {
                        let _ = reply.send(r.map_err(Fail::of));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e))));
                        return Err(e);
                    }
                }
            }
            Req::Render { instance, view, reply } => {
                let _g = self.watch.begin(RENDER_LIMIT);
                let v = views.lock().unwrap().entry(instance.clone()).or_default().clone();
                let made = v
                    .get_or_try_init(|| async {
                        let context = a.with(|mut s| s.get().core.table.push(*view))?;
                        ui.view().call_constructor(a, instance, context).await
                    })
                    .await;
                let drawn = match made {
                    Ok(made) => ui.view().call_render(a, *made).await,
                    Err(e) => Err(e),
                };
                match drawn {
                    Ok(t) => {
                        let _ = reply.send(Ok(t));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e))));
                        return Err(e);
                    }
                }
                let_go(a, v).await?;
            }
            Req::Contributions {
                place,
                session,
                worktree,
                reply,
            } => {
                let _g = self.watch.begin(RENDER_LIMIT);
                let session = match session {
                    Some(s) => Some(a.with(|mut st| st.get().core.table.push(s))?),
                    None => None,
                };
                let worktree = match worktree {
                    Some(w) => Some(a.with(|mut st| st.get().core.table.push(w))?),
                    None => None,
                };
                match ui.call_contributions(a, place, session, worktree).await {
                    Ok(t) => {
                        let _ = reply.send(Ok(t));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e))));
                        return Err(e);
                    }
                }
            }
            Req::Event {
                instance,
                place,
                event,
                reply,
            } => {
                let _g = self.watch.begin(HANDLE_LIMIT);
                let screen = Screen::default();
                let actions = screen.clone();
                let screen = a.with(|mut s| s.get().core.table.push(screen))?;
                let mut view = None;
                let r = if let Some(instance) = instance {
                    let known = views.lock().unwrap().get(&instance).cloned();
                    let Some(made) = known.as_ref().and_then(|v| v.get().copied()) else {
                        let _ = reply.send(Err(Fail::user(NO_VIEW)));
                        return Ok(());
                    };
                    view = known;
                    ui.view().call_handle(a, made, event, screen).await
                } else {
                    ui.call_contribution_event(a, place.unwrap_or_default(), event, screen)
                        .await
                };
                match r {
                    Ok(r) => {
                        let _ = reply.send(r.map(|()| actions.taken()).map_err(Fail::of));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e))));
                        return Err(e);
                    }
                }
                if let Some(v) = view {
                    let_go(a, v).await?;
                }
            }
            Req::Close { instance } => {
                let v = views.lock().unwrap().remove(&instance);
                if let Some(v) = v {
                    let_go(a, v).await?;
                }
            }
            Req::Changed { what, key } => {
                let _g = self.watch.begin(RENDER_LIMIT);
                self.guest.gasho_plugin_lifecycle().call_changed(a, what, key).await?;
            }
            Req::Stop { .. } => {}
        }
        Ok(())
    }
}
