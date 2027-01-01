// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon parts of plugins of plugin API 2 (4rtofl/Gasho.Epic#1175): WebAssembly components of world
// gasho:plugin/daemon-plugin, run in gasho-daemon with wasmtime (gasho-wasm-host), in place of daemon.js (plugins.rs
// chooses). The Gasho server names a plugin's component by its SHA-256
// (DaemonPluginEntry.wasm); gasho-daemon gets it once over HTTP (GET <origin>/plugins/<id>/components/<sha256>),
// checks it, keeps it with its compiled code, and runs each in a store of its own: 512 MB at most, its code stopped by
// the epoch when it runs too long, its WASI only its data-dir (watch.rs, sandbox.rs of gasho-wasm-host). A part that
// traps (past a limit, or a bug of its own) is failed with why, and started again later, as daemon.js is; the others go
// on. What is asked of a part being made ready waits for it. A new version is made ready beside the one that runs, and
// takes the calls once it is; the one before ends when the calls it took have. Calls come as plugin.request
// (methods.call, with the caller "app"), as the hook of a session that stopped (hooks.session-stopped), and as the
// views' messages (plugin.view.*: ui).
mod ask;
mod assets;
mod attachments;
mod commands;
mod data_files;
mod files;
mod gh_args;
mod imports;
pub(crate) mod messages;
mod operations;
mod redraws;
mod run_rules;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::FuturesUnordered;
use gasho_protocol::{
    CommandResult, DaemonPluginEntry, DaemonPluginStatus, DaemonPluginStatusState, DaemonToHub, Int, MachineWire,
    MediaPart, PluginAnyTree, PluginPartKind, PluginScreenAction, PluginStopNotification, PluginTree, PluginTree2,
};
use gasho_wasm_host::asked::{AskedView, AskedViews, CLOSED};
use gasho_wasm_host::bindings::export::{hooks, lifecycle};
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::cache::{self, ComponentCache};
use gasho_wasm_host::core::{
    AppInfo, AskOptions, CallContext, Core, LaunchOptions, Message, Screen, Session, ViewContext, Worktree,
};
use gasho_wasm_host::engine::HostEngine;
use gasho_wasm_host::errors::{Why, cut};
use gasho_wasm_host::groups::{Groups, Write};
use gasho_wasm_host::screens::Later;
use gasho_wasm_host::tree_2;
use gasho_wasm_host::turns::Turns;
use gasho_wasm_host::views::{self, Drawn, Tree, Ui};
use gasho_wasm_host::wasmtime::component::{Accessor, Linker, Resource, TypedFunc};
use gasho_wasm_host::wasmtime::{self, Store};
use gasho_wasm_host::watch::{HANDLE_LIMIT, RENDER_LIMIT, TIMED_OUT, Watch};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::daemon::plugin_work::RemoveUnused;
use crate::github::GitHubProxy;
use crate::media::MediaFailed;
use crate::plugin_host::DRAIN;
use crate::plugins::NO_ANSWER;
use crate::util::{aside, shown_and_kept, write_log_as};
use crate::{log, log_local};
pub use assets::Assets;
pub use attachments::Attachments;
use commands::Commands;
#[cfg(test)]
use imports::{BAD_CWD, NO_PROCESS, NOT_A_COMMAND, NOT_RELAYED, READ_ONLY, READ_ONLY_2};
use imports::{PartCtx, PartState, SCREENS_WRITE_SINCE};

/// A part that ends this many times within the window is not started again (until it is changed).
const MAX_CRASHES: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
const BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How long `stop` may take.
const STOP: Duration = Duration::from_secs(5);
/// How long a hook (session-stopped) is waited for.
const SESSION_STOP: Duration = Duration::from_secs(5);
/// How long a view's render and contributions may take, and a handler: the Gasho server waits a little longer.
const RENDER_WAIT: Duration = Duration::from_secs(10);
const EVENT_WAIT: Duration = Duration::from_secs(61);
/// How long the views wait to be asked for again once gasho-daemon is connected again: long enough for the screens to
/// connect again too, and ask. The others are closed: no screen shows them any more, and nothing else would say so.
pub(crate) const VIEW_WAIT: Duration = Duration::from_secs(60);
/// The most a component may be, in bytes.
const MAX_COMPONENT: u64 = 64 << 20;
const STOP_TITLE_MAX: usize = 120;
const STOP_BODY_MAX: usize = 300;

/// How long what changed of the sessions is gathered before the parts are told (lifecycle.changed("sessions")): longer
/// where it is only when they were last used, which changes all the time while an agent works (gasho-hub tells the hub
/// parts so too).
const SESSIONS_WAIT: Duration = Duration::from_secs(1);
const ACTIVITY_WAIT: Duration = Duration::from_secs(10);
/// The plugin API whose daemon parts are told that the sessions changed.
const SESSIONS_SINCE: &str = "2.2";

pub const NO_COMPONENT: &str = "このプラグインには、working server で動く component（daemon）がありません。";
pub const NOT_RUNNING: &str = "このプラグインは、この working server で動いていません。";
pub const NO_VIEW: &str = "この view はありません。開き直してください。";
pub const NO_SESSION: &str = "このセッションは見つかりません。";
pub const STOPPED: &str = "プラグインが止まりました。";
const TOO_MANY_CRASHES: &str = "10分間に5回止まったので、起動し直すのをやめました。";
const FAILED: &str = "処理に失敗しました。詳しくは、working server の gasho-daemon のログを見てください。";

/// What gasho-daemon gives the parts.
/// When a session's turn started, and the tool it runs: (name, summary, started at).
pub type Activity = (Option<u64>, Option<(String, Option<String>, u64)>);

/// The engine and the linker of the parts, made once; why not, when they cannot be.
type Built = Result<(Arc<HostEngine>, Arc<Linker<PartState>>), String>;

pub trait PartHost: Send + Sync + 'static {
    /// The sessions gasho-daemon tracks, now.
    fn sessions(&self) -> Vec<Session>;
    /// When a session's turn started, and the tool it runs: (name, summary, started at).
    fn activity(&self, id: &str) -> Activity;
    /// The worktrees of the registered repositories and of the sessions.
    fn worktrees(&self) -> Vec<Worktree>;
    /// The folders Gasho offers to start sessions in.
    fn folders(&self) -> Vec<String>;
    /// What runs for a command's name (wasm.commands: a name, looked for on PATH): the agents and gh as gasho-daemon
    /// finds them (GASHO_CLAUDE_BIN, …), the name itself otherwise.
    fn program(&self, name: &str) -> String;
    /// Runs a command of the screens (a HubToDaemon as JSON, without its requestId) as they run it.
    fn command(&self, m: Value) -> BoxFuture<'static, CommandResult>;
    /// Starts a session, with the models picked in Gasho's settings where the plugin sets none.
    fn launch(&self, options: LaunchOptions) -> BoxFuture<'static, CommandResult>;
    /// Removes a worktree as worktree.remove does, when nothing uses it: by what (Err), otherwise.
    fn remove_unused(&self, options: RemoveUnused) -> BoxFuture<'static, Result<CommandResult, String>>;
    /// The end of what the person and the agent said in a session, whole, the oldest first (messages.rs): `max`
    /// messages, or more; none before its first. Why it cannot be read, for the person.
    fn messages(&self, _id: &str, _max: usize) -> BoxFuture<'static, Result<Vec<Message>, String>> {
        Box::pin(async { Err(NO_SESSION.into()) })
    }
    /// Whether a copy of the session can be asked, or why not, for the person.
    fn can_ask_copy(&self, _id: &str) -> Result<(), String> {
        Err(NO_SESSION.into())
    }
    /// Asks a copy of the session, and gives its answer. Stopped once `stop` is true or its sender is gone; ends once
    /// what the copy left is removed.
    fn ask_copy(
        &self,
        _id: &str,
        _prompt: String,
        _options: AskOptions,
        _stop: watch::Receiver<bool>,
    ) -> BoxFuture<'static, Result<String, PluginError>> {
        Box::pin(async { Err(PluginError::User(NO_SESSION.into())) })
    }
}

/// Gets a component from the Gasho server: (plugin, sha256) -> its bytes.
pub type Fetch = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<Vec<u8>, String>> + Send + Sync>;

pub struct WasmOptions {
    /// Where the components and their compiled code are kept.
    pub cache_dir: PathBuf,
    /// Where each part keeps its own files, one folder per plugin (the same as daemon.js's).
    pub data_dir: PathBuf,
    pub machine: MachineWire,
    pub send: Arc<dyn Fn(DaemonToHub) + Send + Sync>,
    pub fetch: Fetch,
    pub host: Arc<dyn PartHost>,
    pub github: Arc<GitHubProxy>,
    /// The images attached on GitHub, read with that gh's token.
    pub attachments: Arc<Attachments>,
    /// The images that the plugins' screens show.
    pub assets: Arc<Assets>,
    /// What runs changed: plugins.rs tells the Gasho server (plugin.status).
    pub changed: Arc<dyn Fn() + Send + Sync>,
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
}

/// What a hub part's method returned (hub.call), or why it failed, for the person.
pub(crate) type HubAnswer = Result<Option<Value>, String>;

type Reply<T> = oneshot::Sender<Result<T, Fail>>;

/// What is asked of a part's store.
enum Req {
    Call {
        method: String,
        params: String,
        context: CallContext,
        /// Until when it may change GitHub, and what that comes of (a method of kind "write").
        write: Option<(Instant, Write)>,
        limit: Duration,
        reply: Reply<String>,
    },
    SessionStopped {
        session: Session,
        reply: Reply<Option<(String, Option<String>)>>,
    },
    Render {
        asked: AskedView,
        view: Box<ViewContext>,
        reply: Reply<Tree>,
    },
    Contributions {
        place: String,
        session: Option<Session>,
        worktree: Option<Worktree>,
        /// The app that shows them.
        app: Box<AppInfo>,
        reply: Reply<Tree>,
    },
    Event {
        instance: Option<String>,
        place: Option<String>,
        event: Value,
        /// The message that says it.
        request: String,
        reply: Reply<Vec<Value>>,
    },
    Close {
        instance: String,
    },
    Changed {
        what: String,
        key: Option<String>,
    },
    /// The last one. `drain`: the calls taken before go on until they end (DRAIN at most). `done`: `stop` has ended.
    Stop {
        drain: bool,
        done: oneshot::Sender<()>,
    },
}

/// What is asked of a part, and who asks: told the part that takes it, or why none does (none for a close, which nobody
/// waits for).
struct Waiting {
    req: Req,
    part: Option<oneshot::Sender<Result<Arc<Part>, Fail>>>,
}

impl Waiting {
    /// Nobody waits for it any more.
    fn given_up(&self) -> bool {
        self.part.as_ref().is_some_and(oneshot::Sender::is_closed)
    }

    /// Gives it to `part`. In the lock of the slots: what a part is sent comes before its Stop.
    fn give(self, part: &Arc<Part>) {
        if self.given_up() {
            return;
        }
        // When the part has ended, the answer is dropped: Part::answer says why.
        let _ = part.tx.send(self.req);
        if let Some(p) = self.part {
            let _ = p.send(Ok(part.clone()));
        }
    }

    fn refuse(self, why: Fail) {
        if let Some(p) = self.part {
            let _ = p.send(Err(why));
        }
    }
}

/// What a part keeps as long as it runs: its component, and what gasho-plugin.json declares. When any of it changes, the
/// part is started anew; its settings and its shared values are told to the one that runs (`tell`).
#[derive(Clone, Debug, PartialEq)]
struct Version {
    sha256: String,
    /// wasm.api.
    api: String,
    /// gasho-plugin.json `permissions` and wasm.permissions.
    permissions: Vec<String>,
    /// wasm.commands.
    commands: Vec<String>,
    hears_stop: bool,
}

impl Version {
    /// None when the plugin has no daemon component.
    fn of(entry: &DaemonPluginEntry) -> Option<Self> {
        let wasm = entry.wasm.as_ref()?;
        Some(Version {
            sha256: daemon_component(entry)?.sha256.clone(),
            api: wasm.api.clone(),
            permissions: wasm
                .permissions
                .iter()
                .flatten()
                .filter_map(|p| serde_json::to_value(p).ok()?.as_str().map(str::to_string))
                .collect(),
            commands: wasm.commands.clone().unwrap_or_default(),
            hears_stop: entry.session_stop == Some(true),
        })
    }
}

/// A part that runs.
struct Part {
    version: Version,
    tx: mpsc::UnboundedSender<Req>,
    ctx: Arc<PartCtx>,
    /// The settings and the shared values of the entry it was last told of. Not those of `ctx`: what the part sets itself
    /// is there before the Gasho server gives it to every part, and it is told of that too.
    told: Mutex<(Map<String, Value>, Map<String, Value>)>,
    /// Why it ended, once it has.
    ended: tokio::sync::watch::Receiver<Option<String>>,
}

impl Part {
    /// The answer to what the store was asked, or why it ended.
    async fn answer<T>(
        &self,
        answer: oneshot::Receiver<Result<T, Fail>>,
        until: tokio::time::Instant,
    ) -> Result<T, Fail> {
        match tokio::time::timeout_at(until, answer).await {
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
}

/// A version being made ready: got, compiled, started.
struct Starting {
    /// Tells it from another start, also of the same version.
    id: u64,
    version: Option<Version>,
    task: tokio::task::AbortHandle,
}

struct Slot {
    serial: u64,
    entry: DaemonPluginEntry,
    part: Option<Arc<Part>>,
    /// The version being made ready.
    starting: Option<Starting>,
    /// What came while no part could take it, in order.
    waiting: Vec<Waiting>,
    /// Why the version `.0` failed (none: the plugin has no daemon component); `.2`: it will be started again (after a
    /// crash).
    failed: Option<(Option<Version>, String, bool)>,
    crashes: Vec<Instant>,
    backoff: Duration,
    restart: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
struct Inner {
    slots: IndexMap<String, Slot>,
    serial: u64,
    closed: bool,
    shared_asks: HashMap<String, oneshot::Sender<Option<String>>>,
    hub_asks: HashMap<String, oneshot::Sender<HubAnswer>>,
    next_ask: u64,
    /// The Gasho server relays hub.call to the hub parts (hub.features "plugin.hub"): forgotten at each welcome.
    relays_hub_calls: bool,
}

pub struct WasmPlugins {
    opts: WasmOptions,
    cache: ComponentCache,
    engine: OnceLock<Built>,
    /// Whose component is compiled.
    turns: Arc<Turns>,
    inner: Mutex<Inner>,
    told: Mutex<Told>,
    /// What machine.name said, for the parts that run and those to come.
    machine_name: Arc<Mutex<Option<String>>>,
    /// The views the screens show, whether their parts run or not.
    asked: AskedViews,
    /// The commands the parts run.
    commands: Arc<Commands>,
    me: Weak<WasmPlugins>,
}

/// The sessions as the parts were told of them last, or will be.
#[derive(Default)]
struct Told {
    sessions: Vec<Session>,
    /// When they are told, and which telling that is: an earlier one takes its place.
    due: Option<tokio::time::Instant>,
    serial: u64,
}

/// How long the parts wait to be told that the sessions are `now` and no longer `was`; None when they are the same.
fn told_after(was: &[Session], now: &[Session]) -> Option<Duration> {
    if was == now {
        return None;
    }
    let but_activity = |s: &Session| Session {
        last_activity_at: None,
        ..s.clone()
    };
    let same = was.len() == now.len() && was.iter().zip(now).all(|(a, b)| but_activity(a) == but_activity(b));
    Some(if same { ACTIVITY_WAIT } else { SESSIONS_WAIT })
}

impl Slot {
    /// Whether what runs is what the Gasho server asked for.
    fn runs_wanted(&self) -> bool {
        self.part
            .as_ref()
            .is_some_and(|p| Some(&p.version) == Version::of(&self.entry).as_ref())
    }

    fn is_start(&self, id: u64) -> bool {
        self.starting.as_ref().is_some_and(|s| s.id == id)
    }

    /// Makes nothing ready any more, now or later.
    fn give_up_start(&mut self) {
        if let Some(s) = self.starting.take() {
            s.task.abort();
        }
        if let Some(r) = self.restart.take() {
            r.abort();
        }
    }

    fn refuse_waiting(&mut self, why: &str) {
        for w in self.waiting.drain(..) {
            w.refuse(Fail::user(why));
        }
    }
}

/// The component of a plugin's daemon part.
fn daemon_component(entry: &DaemonPluginEntry) -> Option<&gasho_protocol::PluginComponent> {
    entry
        .wasm
        .as_ref()?
        .components
        .iter()
        .find(|c| c.part == PluginPartKind::Daemon)
}

/// Whether gasho-daemon runs `entry`'s component (and not its daemon.js): it has one of part "daemon", for a plugin
/// API 2 this gasho-daemon serves.
pub fn runs_component(entry: &DaemonPluginEntry) -> bool {
    entry
        .wasm
        .as_ref()
        .is_some_and(|w| gasho_wasm_host::serves(&w.api) && daemon_component(entry).is_some())
}

/// The first `max` characters (UTF-16 code units, as `slice` counts them).
fn js_slice(s: &str, max: usize) -> String {
    if crate::util::js_len(s) <= max {
        return s.into();
    }
    let units: Vec<u16> = s.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// A session, from what gasho-daemon says of it (SessionInfo or SessionWire, as JSON).
pub fn session_of(machine: &str, v: &Value) -> Session {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let gh = |g: &Value| {
        Some((
            g.get("owner")?.as_str()?.to_string(),
            g.get("name")?.as_str()?.to_string(),
        ))
    };
    Session {
        id: s("sessionId").unwrap_or_default(),
        machine: machine.into(),
        agent: s("agent").unwrap_or_else(|| "claude".into()),
        cwd: s("cwd").unwrap_or_default(),
        name: s("name").filter(|n| !n.is_empty()),
        managed: v.get("managed") == Some(&json!(true)),
        profile: s("profile"),
        status: match s("status").as_deref() {
            Some("idle") => "idle",
            Some("busy") => "busy",
            Some("waiting") => "waiting",
            _ => "unknown",
        }
        .into(),
        github: v.get("github").and_then(gh),
        branch: s("gitBranch"),
        repos: v
            .get("repos")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|r| {
                        let path = r.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
                        let dir = r
                            .get("dir")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("{}/{path}", s("cwd").unwrap_or_default()));
                        (
                            path,
                            dir,
                            r.get("github").and_then(gh),
                            r.get("branch").and_then(Value::as_str).map(str::to_string),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
        title: s("title").filter(|t| !t.is_empty()),
        started_at: v.get("startedAt").and_then(Value::as_u64),
        last_activity_at: v.get("lastActivityAt").and_then(Value::as_u64),
        pending_inputs: count(v.get("pendingInputs").and_then(Value::as_u64)),
        background: count(v.get("background").and_then(Value::as_array).map(|b| b.len() as u64)),
        awaiting: v.pointer("/awaiting/for").and_then(Value::as_str).map(str::to_string),
        previous_ids: v
            .get("previousSessionIds")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default(),
        model: s("model"),
    }
}

fn count(n: Option<u64>) -> u32 {
    n.map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn app_of(app: &gasho_protocol::PluginAppInfo) -> AppInfo {
    AppInfo {
        kind: app.kind.clone(),
        revision: u32::try_from(app.revision.0).unwrap_or(1),
        narrow: app.narrow,
        settings: Value::Object(app.settings.clone()).to_string(),
        utc_offset: app
            .utc_offset
            .as_ref()
            .and_then(|m| i32::try_from(m.0).ok())
            .unwrap_or(0),
        hidden: app.visible == Some(false),
        kept: app.kept.clone().unwrap_or_default().into_iter().collect(),
    }
}

impl WasmPlugins {
    pub fn new(opts: WasmOptions) -> Arc<Self> {
        Arc::new_cyclic(|me| WasmPlugins {
            cache: ComponentCache::new(opts.cache_dir.clone()),
            opts,
            engine: OnceLock::new(),
            turns: Turns::new(),
            inner: Mutex::new(Inner::default()),
            told: Mutex::default(),
            machine_name: Arc::default(),
            asked: AskedViews::default(),
            commands: Arc::default(),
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

    /// The plugins whose components should run here (plugins.rs gives only those): the others stop.
    pub fn update(&self, entries: Vec<DaemonPluginEntry>) {
        let mut start = Vec::new();
        let mut stops = Vec::new();
        {
            let mut inner = self.inner.lock().unwrap();
            let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect();
            let there: Vec<&str> = ids.iter().map(String::as_str).collect();
            self.opts.assets.only(&there);
            let gone: Vec<String> = inner.slots.keys().filter(|id| !ids.contains(id)).cloned().collect();
            for id in gone {
                if let Some(mut slot) = inner.slots.shift_remove(&id) {
                    stops.extend(Self::halt(&mut slot));
                }
            }
            for entry in entries {
                let id = entry.id.clone();
                let version = Version::of(&entry);
                if !inner.slots.contains_key(&id) {
                    inner.serial += 1;
                    let serial = inner.serial;
                    inner.slots.insert(
                        id.clone(),
                        Slot {
                            serial,
                            entry: entry.clone(),
                            part: None,
                            starting: None,
                            waiting: Vec::new(),
                            failed: None,
                            crashes: Vec::new(),
                            backoff: BACKOFF,
                            restart: None,
                        },
                    );
                }
                let slot = inner.slots.get_mut(&id).unwrap();
                let was = std::mem::replace(&mut slot.entry, entry);
                if !slot.entry.run {
                    slot.failed = None;
                    slot.crashes.clear();
                    stops.extend(Self::halt(slot));
                    continue;
                }
                if !was.run || Version::of(&was) != version {
                    slot.failed = None;
                    slot.crashes.clear();
                    slot.backoff = BACKOFF;
                }
                // Also when another version is wanted: until that one runs, this one goes on answering.
                if let Some(p) = &slot.part {
                    Self::tell(p, &slot.entry);
                }
                if slot.runs_wanted() {
                    // Another version was asked for meanwhile, and is not any more.
                    slot.give_up_start();
                    continue;
                }
                if slot.starting.as_ref().is_some_and(|s| s.version == version) {
                    continue;
                }
                if slot.failed.as_ref().is_some_and(|f| f.0 == version) {
                    continue;
                }
                // What runs goes on until this version is ready.
                slot.give_up_start();
                start.push((id, slot.serial));
            }
        }
        for p in stops {
            tokio::spawn(async move { Self::stop_part(&p, true).await });
        }
        for (id, serial) in start {
            self.start(id, serial);
        }
        (self.opts.changed)();
    }

    /// Tells a part what changed in its entry since it was last told: its settings, its shared values.
    fn tell(p: &Part, now: &DaemonPluginEntry) {
        let mut told = p.told.lock().unwrap();
        let (settings, shared) = std::mem::replace(&mut *told, (now.settings.clone(), now.shared.clone()));
        if settings != now.settings {
            *p.ctx.settings.lock().unwrap() = now.settings.clone();
            let _ = p.tx.send(Req::Changed {
                what: "settings".into(),
                key: None,
            });
        }
        if shared != now.shared {
            let mut keys: Vec<&String> = now
                .shared
                .keys()
                .filter(|k| shared.get(*k) != now.shared.get(*k))
                .collect();
            keys.extend(shared.keys().filter(|k| !now.shared.contains_key(*k)));
            *p.ctx.shared.lock().unwrap() = now.shared.clone();
            for k in keys {
                let _ = p.tx.send(Req::Changed {
                    what: "shared".into(),
                    key: Some(k.clone()),
                });
            }
        }
    }

    /// Takes the part off its slot (to stop it): nothing is made ready any more, and what waits for it is refused.
    fn halt(slot: &mut Slot) -> Option<Arc<Part>> {
        slot.give_up_start();
        slot.refuse_waiting(NOT_RUNNING);
        slot.part.take()
    }

    /// Stops a part taken off its slot, until its `stop` has ended. `drain`: the calls it took go on after that until
    /// they end, as those of daemon.js do (HostProcess::retire).
    async fn stop_part(p: &Part, drain: bool) {
        let (done, wait) = oneshot::channel();
        if p.tx.send(Req::Stop { drain, done }).is_ok() {
            let _ = tokio::time::timeout(STOP + Duration::from_secs(1), wait).await;
        }
    }

    fn start(&self, id: String, serial: u64) {
        let me = self.me.clone();
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return;
        }
        inner.serial += 1;
        let start = inner.serial;
        let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.serial == serial) else {
            return;
        };
        // It takes the lock first: `starting` is set by then.
        let task = tokio::spawn(async move {
            let Some(me) = me.upgrade() else { return };
            me.run_slot(id, serial, start).await;
        });
        slot.starting = Some(Starting {
            id: start,
            version: Version::of(&slot.entry),
            task: task.abort_handle(),
        });
    }

    /// Gets the component (from the cache, or the Gasho server), checks it, and runs it until it ends. The version before
    /// it takes the calls until it is ready.
    async fn run_slot(self: &Arc<Self>, id: String, serial: u64, start: u64) {
        let Some(entry) = self.entry_of(&id, serial, start) else {
            return;
        };
        let (Some(version), Some(c)) = (Version::of(&entry), daemon_component(&entry)) else {
            return self.fail(&id, serial, start, NO_COMPONENT.into(), false);
        };
        let bytes = match self.component_bytes(&id, &version.sha256, c.size.0).await {
            Ok(b) => b,
            Err((e, retry)) => return self.fail(&id, serial, start, e.into(), retry),
        };
        let started = self.instantiate(&entry, &version, bytes).await;
        let (part, run) = match started {
            Ok(s) => s,
            Err(e) => return self.fail(&id, serial, start, e, false),
        };
        let part = Arc::new(part);
        let before = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner
                .slots
                .get_mut(&id)
                .filter(|s| s.serial == serial && s.is_start(start))
            else {
                drop(inner);
                tokio::spawn(async move { Self::stop_part(&part, false).await });
                return;
            };
            slot.starting = None;
            // What `update` changed while it was starting is only in the slot: told in the same lock, so that none is
            // missed.
            Self::tell(&part, &slot.entry);
            for w in slot.waiting.drain(..) {
                w.give(&part);
            }
            slot.failed = None;
            slot.part.replace(part.clone())
        };
        let sha = &version.sha256;
        log!("plugin {id}: its component {} runs", &sha[..12.min(sha.len())]);
        (self.opts.changed)();
        if let Some(b) = before {
            if b.version.sha256 == *sha {
                // plugin.status is the same: the Gasho server does not know that the views are gone.
                for instance in b.ctx.views.instances() {
                    (self.opts.send)(DaemonToHub::PluginViewInvalidate {
                        instance,
                        plugin: id.clone(),
                    });
                }
            }
            tokio::spawn(async move { Self::stop_part(&b, true).await });
        }
        let why = run.await;
        self.ended(&id, serial, &part, why);
    }

    fn entry_of(&self, id: &str, serial: u64, start: u64) -> Option<DaemonPluginEntry> {
        let inner = self.inner.lock().unwrap();
        inner
            .slots
            .get(id)
            .filter(|s| s.serial == serial && s.is_start(start))
            .map(|s| s.entry.clone())
    }

    /// The component's bytes, checked: from the cache, or got from the Gasho server and kept. `.1` of an error: to try
    /// again later (it could not be got).
    async fn component_bytes(&self, id: &str, sha: &str, size: i64) -> Result<Vec<u8>, (String, bool)> {
        if !cache::is_sha256(sha) {
            return Err((cache::SHA256_MISMATCH.into(), false));
        }
        if let Some(b) = self.cache.kept(sha) {
            return Ok(b);
        }
        if u64::try_from(size).unwrap_or(u64::MAX) > MAX_COMPONENT {
            return Err((format!("component が大きすぎます（{size} バイト）。"), false));
        }
        let bytes = (self.opts.fetch)(id.into(), sha.into()).await.map_err(|e| (e, true))?;
        if let Err(e) = cache::verify(&bytes, sha) {
            return Err((e.to_string(), false));
        }
        if let Err(e) = self.cache.keep(sha, &bytes) {
            log!("plugin {id}: could not keep its component: {e:#}");
        }
        Ok(bytes)
    }

    /// Compiles (or loads the compiled code of) the component, and starts its store: the part, and its run.
    async fn instantiate(
        self: &Arc<Self>,
        entry: &DaemonPluginEntry,
        version: &Version,
        bytes: Vec<u8>,
    ) -> Result<(Part, BoxFuture<'static, Why>), Why> {
        let (engine, linker) = self.engine()?;
        let cache = ComponentCache::new(self.opts.cache_dir.clone());
        // One that is not wanted any more is dropped with its task (give_up_start), and its place in the line with it.
        let component = self
            .turns
            .load(cache, engine.engine(), version.sha256.clone(), bytes, || true)
            .await
            .map_err(|e| format!("component を読めませんでした：{e:#}"))?
            .ok_or(STOPPED)?;
        if component.compiled {
            log!("plugin {}: compiled its component", entry.id);
        }
        let data_dir = self.opts.data_dir.join(&entry.id);
        make_private_dir(&data_dir).await?;
        let ctx = Arc::new(PartCtx {
            id: entry.id.clone(),
            version: version.sha256.clone(),
            api: version.api.clone(),
            machine: self.opts.machine.clone(),
            machine_name: self.machine_name.clone(),
            settings: Mutex::new(entry.settings.clone()),
            shared: Mutex::new(entry.shared.clone()),
            data_dir: data_dir.clone(),
            permissions: version.permissions.clone().into(),
            views: Arc::default(),
            screens: {
                let (send, plugin) = (self.opts.send.clone(), entry.id.clone());
                Later::new(Arc::new(move |instance, actions| {
                    if let Some(actions) = screen_actions(actions) {
                        send(DaemonToHub::PluginViewScreen {
                            actions,
                            instance,
                            plugin: plugin.clone(),
                        });
                    }
                }))
            },
            commands: version.commands.clone(),
            running: self.commands.clone(),
            groups: Groups::new(),
            redraws: redraws::of(entry.id.clone(), self.opts.send.clone()),
            host: self.opts.host.clone(),
            github: self.opts.github.clone(),
            attachments: self.opts.attachments.clone(),
            assets: self.opts.assets.clone(),
            send: self.opts.send.clone(),
            plugins: self.me.clone(),
        });
        let id = entry.id.clone();
        let wasi = gasho_wasm_host::sandbox::wasi(
            &data_dir,
            Arc::new(move |stream, line| log_local!("plugin {id} ({stream}): {line}")),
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
        store.task_group_hook(ctx.groups.hook());
        let exceeded = store.data().core.limits.exceeded();
        let cannot = |e: wasmtime::Error| Why::not_started(&e, exceeded.load(Ordering::Relaxed), watch.cut());
        let pre = linker.instantiate_pre(&component.component).map_err(cannot)?;
        let instance = pre.instantiate_async(&mut store).await.map_err(cannot)?;
        let guest = |e: wasmtime::Error| format!("{e:#}");
        let lifecycle = lifecycle::GuestIndices::new(&pre)
            .and_then(|i| i.load(&mut store, &instance))
            .map_err(guest)?;
        let hooks = hooks::GuestIndices::new(&pre)
            .and_then(|i| i.load(&mut store, &instance))
            .map_err(guest)?;
        let ui = Ui::load(&mut store, &pre, &instance, |s| &mut s.core, ctx.views.clone()).map_err(guest)?;
        let call = methods_call(&mut store, &instance)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let (ended_tx, ended) = tokio::sync::watch::channel(None);
        let (ready_tx, ready) = oneshot::channel();
        let serve = Serve {
            lifecycle,
            hooks,
            ui,
            call,
            watch,
            groups: ctx.groups.clone(),
            exceeded,
        };
        let run: BoxFuture<'static, Why> = Box::pin(async move {
            let why = serve.run(store, rx, ready_tx).await;
            let _ = ended_tx.send(Some(why.said.clone()));
            why
        });
        let (run_tx, run_rx) = oneshot::channel();
        tokio::spawn(async move {
            let _ = run_tx.send(run.await);
        });
        // Running once init has answered.
        match ready.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(run_rx.await.unwrap_or_else(|_| STOPPED.into())),
        }
        let part = Part {
            version: version.clone(),
            tx,
            ctx,
            told: Mutex::new((entry.settings.clone(), entry.shared.clone())),
            ended,
        };
        Ok((
            part,
            Box::pin(async move { run_rx.await.unwrap_or_else(|_| STOPPED.into()) }),
        ))
    }

    fn fail(&self, id: &str, serial: u64, start: u64, why: Why, retry: bool) {
        let error = cut(&why.said);
        {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
                return;
            };
            // Replaced while it was starting: the one that took its place goes on.
            let Some(s) = slot.starting.take_if(|s| s.id == start) else {
                return;
            };
            // A part that runs goes on, and nothing waits then.
            slot.failed = Some((s.version, error.into(), retry));
            slot.refuse_waiting(error);
        }
        log_why(&format!("plugin {id}: its component does not run"), &why);
        if retry {
            self.restart_later(id, serial);
        }
        (self.opts.changed)();
    }

    /// The part ended: failed with why, and started again later, unless it was stopped.
    fn ended(&self, id: &str, serial: u64, part: &Arc<Part>, why: Why) {
        let error = cut(&why.said);
        let again = {
            let mut inner = self.inner.lock().unwrap();
            let Some(slot) = inner.slots.get_mut(id).filter(|s| s.serial == serial) else {
                return;
            };
            if !slot.part.as_ref().is_some_and(|p| Arc::ptr_eq(p, part)) {
                // Stopped (or replaced): nothing failed.
                return;
            }
            let wanted = slot.runs_wanted();
            slot.part = None;
            if !wanted {
                // Another version is made ready, or could not be: that one is started, not this.
                log_why(&format!("plugin {id}: the component before stopped"), &why);
                drop(inner);
                return (self.opts.changed)();
            }
            let now = Instant::now();
            slot.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            slot.crashes.push(now);
            log_why(&format!("plugin {id}: its component stopped"), &why);
            if slot.crashes.len() >= MAX_CRASHES {
                slot.failed = Some((Some(part.version.clone()), format!("{error} {TOO_MANY_CRASHES}"), false));
                false
            } else {
                slot.failed = Some((Some(part.version.clone()), error.into(), true));
                true
            }
        };
        if again {
            self.restart_later(id, serial);
        }
        (self.opts.changed)();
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
                if !slot.entry.run || slot.starting.is_some() || slot.runs_wanted() {
                    return;
                }
                slot.restart = None;
                // While the version before runs, this one has failed until it runs.
                if slot.part.is_none() {
                    slot.failed = None;
                }
            }
            me.start(id, serial);
        }));
    }

    /// What runs, for plugin.status.
    pub fn status(&self) -> Vec<DaemonPluginStatus> {
        let inner = self.inner.lock().unwrap();
        inner
            .slots
            .values()
            .map(|s| {
                let sha = daemon_component(&s.entry).map(|c| c.sha256.clone());
                let mut st = DaemonPluginStatus {
                    error: None,
                    hash: None,
                    id: s.entry.id.clone(),
                    sha256: sha,
                    state: DaemonPluginStatusState::Off,
                };
                if !s.entry.run {
                    return st;
                }
                if let Some(p) = &s.part {
                    st.sha256 = Some(p.version.sha256.clone());
                }
                // A new version that failed is said also while the one before runs.
                if let Some((_, error, _)) = &s.failed {
                    st.state = DaemonPluginStatusState::Failed;
                    st.error = Some(error.clone());
                } else if s.part.is_some() {
                    st.state = DaemonPluginStatusState::Running;
                } else {
                    st.state = DaemonPluginStatusState::Stopped;
                }
                st
            })
            .collect()
    }

    pub fn has(&self, plugin: &str) -> bool {
        self.inner.lock().unwrap().slots.contains_key(plugin)
    }

    /// Asks the plugin's part, once it is ready: its answer, or why there is none, within `wait` in all.
    async fn ask<T>(&self, plugin: &str, make: impl FnOnce(Reply<T>) -> Req, wait: Duration) -> Result<T, Fail> {
        let until = tokio::time::Instant::now() + wait;
        let (reply, answer) = oneshot::channel();
        let (tx, part) = oneshot::channel();
        self.hand(
            plugin,
            Waiting {
                req: make(reply),
                part: Some(tx),
            },
        );
        match tokio::time::timeout_at(until, part).await {
            Ok(Ok(part)) => part?.answer(answer, until).await,
            Ok(Err(_)) => Err(Fail::user(NOT_RUNNING)),
            Err(_) => Err(Fail::user(NO_ANSWER)),
        }
    }

    /// Gives what is asked to the plugin's part, or keeps it until one is ready.
    fn hand(&self, plugin: &str, w: Waiting) {
        let mut inner = self.inner.lock().unwrap();
        let closed = inner.closed;
        let Some(slot) = inner.slots.get_mut(plugin).filter(|s| s.entry.run && !closed) else {
            return w.refuse(Fail::user(NOT_RUNNING));
        };
        if let Some(p) = &slot.part {
            return w.give(p);
        }
        if let Some((_, error, _)) = slot.failed.as_ref().filter(|_| slot.starting.is_none()) {
            return w.refuse(Fail::user(error));
        }
        slot.waiting.retain(|w| !w.given_up());
        slot.waiting.push(w);
    }

    /// A session gasho-daemon hands over, with what plugin API 2.2 tells of one: it is taken from the list the screens
    /// are told, as a call's, a view's or a hook's session says less (SessionWire).
    fn whole(&self, session: Session) -> Session {
        let listed = self.opts.host.sessions().into_iter().find(|s| s.id == session.id);
        let Some(l) = listed else { return session };
        Session {
            status: l.status,
            title: l.title,
            started_at: l.started_at,
            last_activity_at: l.last_activity_at,
            pending_inputs: l.pending_inputs,
            background: l.background,
            awaiting: l.awaiting,
            previous_ids: l.previous_ids,
            model: l.model,
            ..session
        }
    }

    /// A call of a method (plugin.request: methods.call).
    #[allow(clippy::too_many_arguments)]
    pub async fn request(
        &self,
        request_id: &str,
        plugin: &str,
        session: Option<Session>,
        method: String,
        params: Option<Value>,
        timeout: Duration,
        write: bool,
        caller: &str,
    ) -> Result<Option<Value>, Fail> {
        let context = CallContext {
            kind: if write { "write" } else { "read" }.into(),
            caller: caller.into(),
            machine: None,
            session: session.map(|s| self.whole(s)),
        };
        let params = params.unwrap_or(Value::Null).to_string();
        // As long as its answer is waited for: past it, the person was told that it failed.
        let write = write.then(|| {
            let of = Write {
                screen: false,
                request: request_id.into(),
            };
            (Instant::now() + timeout, of)
        });
        let r = self
            .ask(
                plugin,
                |reply| Req::Call {
                    method,
                    params,
                    context,
                    write,
                    limit: timeout,
                    reply,
                },
                timeout,
            )
            .await?;
        Ok(serde_json::from_str(&r).ok())
    }

    /// Whether a part running here may have something to say when a session stops.
    pub fn hears_session_stop(&self) -> bool {
        self.inner
            .lock()
            .unwrap()
            .slots
            .values()
            .any(|s| s.part.as_ref().is_some_and(|p| p.version.hears_stop))
    }

    /// What the parts say of a session that ended a turn: the first answer, in the order of the plugins.
    pub async fn session_stop(&self, session: Session) -> Option<PluginStopNotification> {
        let session = self.whole(session);
        let until = tokio::time::Instant::now() + SESSION_STOP;
        // One being made ready is not waited for, as with daemon.js.
        let asked: Vec<_> = {
            let inner = self.inner.lock().unwrap();
            inner
                .slots
                .values()
                .filter_map(|s| {
                    let p = s.part.clone().filter(|p| p.version.hears_stop)?;
                    let (reply, answer) = oneshot::channel();
                    let session = session.clone();
                    let _ = p.tx.send(Req::SessionStopped { session, reply });
                    Some((s.entry.id.clone(), p, answer))
                })
                .collect()
        };
        let answers = futures_util::future::join_all(asked.into_iter().map(|(id, p, answer)| async move {
            match p.answer(answer, until).await {
                Ok(Some((title, body))) => {
                    let title = title.trim();
                    (!title.is_empty()).then(|| PluginStopNotification {
                        body: body
                            .map(|b| js_slice(b.trim(), STOP_BODY_MAX))
                            .filter(|b| !b.is_empty()),
                        plugin: id.clone(),
                        title: js_slice(title, STOP_TITLE_MAX),
                    })
                }
                Ok(None) => None,
                Err(e) => {
                    log!("plugin {id}: session-stopped failed: {}", aside(&e.error));
                    None
                }
            }
        }))
        .await;
        answers.into_iter().flatten().next()
    }

    /// The folders Gasho offers changed.
    pub fn folders_changed(&self) {
        self.changed_all("folders");
    }

    /// machine.name: the name this working server is registered by.
    pub fn machine_named(&self, name: String) {
        *self.machine_name.lock().unwrap() = Some(name);
    }

    /// The sessions may have changed: the parts that know plugin API 2.2 are told, a while after the first change.
    pub fn sessions_now(&self, now: impl FnOnce() -> Vec<Session>) {
        let heard = {
            let inner = self.inner.lock().unwrap();
            let mut parts = inner.slots.values().filter_map(|s| s.part.as_ref());
            parts.any(|p| gasho_wasm_host::since(&p.version.api, SESSIONS_SINCE))
        };
        if !heard {
            return;
        }
        let mut now = now();
        now.sort_by(|a, b| a.id.cmp(&b.id));
        let (due, serial) = {
            let mut told = self.told.lock().unwrap();
            let Some(wait) = told_after(&told.sessions, &now) else {
                return;
            };
            told.sessions = now;
            let due = tokio::time::Instant::now() + wait;
            if told.due.is_some_and(|d| d <= due) {
                return;
            }
            told.due = Some(due);
            told.serial += 1;
            (due, told.serial)
        };
        let me = self.me.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(due).await;
            let Some(me) = me.upgrade() else { return };
            {
                let mut told = me.told.lock().unwrap();
                if told.serial != serial {
                    return;
                }
                told.due = None;
            }
            me.changed_since("sessions", SESSIONS_SINCE);
        });
    }

    fn changed_all(&self, what: &str) {
        self.changed_since(what, "2.0");
    }

    /// Tells the parts built for the plugin API `api` or later.
    fn changed_since(&self, what: &str, api: &str) {
        let inner = self.inner.lock().unwrap();
        let parts = inner.slots.values().filter_map(|s| s.part.as_ref());
        for p in parts.filter(|p| gasho_wasm_host::since(&p.version.api, api)) {
            let _ = p.tx.send(Req::Changed {
                what: what.into(),
                key: None,
            });
        }
    }

    /// plugin.view.render came: to be called at once, before anything is waited for, so that a plugin.view.close that
    /// comes after it holds. `draw` draws it.
    pub fn asked(&self, plugin: &str, instance: String) -> AskedView {
        self.asked.ask(plugin, &instance)
    }

    /// `asked` and `draw`.
    pub async fn render(&self, plugin: &str, instance: String, view: ViewContext) -> Result<Drawn, String> {
        self.draw(self.asked(plugin, instance), view).await
    }

    /// The tree of a view that was asked for, checked.
    pub async fn draw(&self, asked: AskedView, mut view: ViewContext) -> Result<Drawn, String> {
        view.session = view.session.map(|s| self.whole(s));
        let plugin = asked.plugin.clone();
        let tree = self
            .ask(
                &plugin,
                |reply| Req::Render {
                    asked,
                    view: Box::new(view),
                    reply,
                },
                RENDER_WAIT,
            )
            .await
            .map_err(|f| visible(&f))?;
        tree.of_view()
    }

    /// plugin.view.contributions, for `app`.
    pub async fn contributions(
        &self,
        plugin: &str,
        place: String,
        session: Option<Session>,
        worktree: Option<Worktree>,
        app: AppInfo,
    ) -> Result<Drawn, String> {
        let session = session.map(|s| self.whole(s));
        let tree = self
            .ask(
                plugin,
                |reply| Req::Contributions {
                    place,
                    session,
                    worktree,
                    app: Box::new(app),
                    reply,
                },
                RENDER_WAIT,
            )
            .await
            .map_err(|f| visible(&f))?;
        tree.of_contributions()
    }

    /// Part of an image that the plugin's screens show (plugin.asset.get).
    pub async fn asset(&self, plugin: &str, name: &str, offset: Int, length: Int) -> Result<MediaPart, MediaFailed> {
        self.opts.assets.read(plugin, name, offset, length).await
    }

    /// plugin.view.event: what the handler asked of the screen.
    pub async fn event(
        &self,
        request_id: &str,
        plugin: &str,
        instance: Option<String>,
        place: Option<String>,
        event: &Value,
    ) -> Result<Vec<Value>, String> {
        let event = event.clone();
        self.ask(
            plugin,
            |reply| Req::Event {
                instance,
                place,
                event,
                request: request_id.into(),
                reply,
            },
            EVENT_WAIT,
        )
        .await
        .map_err(|f| visible(&f))
    }

    /// plugin.view.close.
    pub fn close(&self, plugin: &str, instance: String) {
        self.asked.close(plugin, &instance);
        self.hand(
            plugin,
            Waiting {
                req: Req::Close { instance },
                part: None,
            },
        );
    }

    /// Connected to the Gasho server (again): the views it does not ask for again within VIEW_WAIT are closed. It may be
    /// another one than before, which knows none of them, and what was closed meanwhile was not told. `still`: whether
    /// the connection lasted until now. When it did not, the next one counts anew.
    pub fn connected(&self, still: impl Fn() -> bool + Send + 'static) {
        let connection = self.asked.connected();
        if self.asked.left(connection).is_empty() {
            return;
        }
        let me = self.me.clone();
        let until = tokio::time::Instant::now() + VIEW_WAIT;
        tokio::spawn(async move {
            tokio::time::sleep_until(until).await;
            let Some(me) = me.upgrade().filter(|_| still()) else {
                return;
            };
            for (plugin, instance) in me.asked.left(connection) {
                me.close(&plugin, instance);
            }
        });
    }

    /// A plugin.shared.set to send: its requestId, and the answer (an error, or none).
    pub(crate) fn ask_shared(&self) -> (String, oneshot::Receiver<Option<String>>) {
        let mut inner = self.inner.lock().unwrap();
        inner.next_ask += 1;
        let id = format!("wasm-shared-{}", inner.next_ask);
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

    /// Whether the Gasho server relays hub.call to the plugins' hub parts (hub.features "plugin.hub").
    pub fn relays_hub_calls(&self, on: bool) {
        self.inner.lock().unwrap().relays_hub_calls = on;
    }

    /// A plugin.hub.call to send: its requestId, and the answer; none when the Gasho server relays none.
    pub(crate) fn ask_hub(&self) -> Option<(String, oneshot::Receiver<HubAnswer>)> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.relays_hub_calls {
            return None;
        }
        inner.next_ask += 1;
        let id = format!("wasm-hub-{}", inner.next_ask);
        let (tx, rx) = oneshot::channel();
        inner.hub_asks.insert(id.clone(), tx);
        Some((id, rx))
    }

    pub(crate) fn forget_hub(&self, request_id: &str) {
        self.inner.lock().unwrap().hub_asks.remove(request_id);
    }

    /// plugin.hub.result: what the hub part's method returned, or why it failed (for the person).
    pub fn hub_result(&self, request_id: &str, result: Option<Value>, error: Option<String>) {
        if let Some(tx) = self.inner.lock().unwrap().hub_asks.remove(request_id) {
            let _ = tx.send(match error {
                Some(e) => Err(e),
                None => Ok(result),
            });
        }
    }

    /// Stops every part, as gasho-daemon is stopping, and the commands they ran; none starts again.
    pub async fn stop_all(&self) {
        // What a part may take (stop_part), which its commands then have too.
        let by = tokio::time::Instant::now() + STOP + Duration::from_secs(1);
        let parts: Vec<Arc<Part>> = {
            let mut inner = self.inner.lock().unwrap();
            inner.closed = true;
            inner.slots.values_mut().filter_map(Self::halt).collect()
        };
        futures_util::future::join_all(parts.iter().map(|p| Self::stop_part(p, false))).await;
        self.commands.end_all(by).await;
    }
}

/// What the person sees of a failure: an internal one is logged.
fn visible(f: &Fail) -> String {
    if f.user {
        f.error.clone()
    } else {
        log!("plugin: {}", aside(&f.error));
        FAILED.into()
    }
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

type CallFn = TypedFunc<(String, String, Resource<CallContext>), (Result<String, PluginError>,)>;

/// methods.call, called directly: its task group is marked when the method may write (groups.rs).
fn methods_call(store: &mut Store<PartState>, instance: &wasmtime::component::Instance) -> Result<CallFn, String> {
    let iface = instance
        .get_export_index(
            &mut *store,
            None,
            &format!("gasho:plugin/methods@{}", gasho_wasm_host::WIT),
        )
        .ok_or("component に gasho:plugin/methods がありません。")?;
    let f = instance
        .get_export_index(&mut *store, Some(&iface), "call")
        .ok_or("component に methods.call がありません。")?;
    instance
        .get_typed_func(&mut *store, f)
        .map_err(|e| format!("methods.call の形が違います：{e:#}"))
}

/// A part's store, serving what is asked of it until it is stopped or traps.
struct Serve {
    lifecycle: lifecycle::Guest,
    hooks: hooks::Guest,
    ui: Ui<PartState>,
    call: CallFn,
    watch: Watch,
    groups: Groups,
    exceeded: Arc<AtomicBool>,
}

/// Logs `what` happened, and why: what stdout has of it and what the files of the log have are cut each on its own, as
/// the marks around what the plugin said are no characters of it.
fn log_why(what: &str, why: &Why) {
    let (shown, kept) = shown_and_kept(&why.logged);
    let line = |why: &str| format!("{what}: {}", cut(why));
    write_log_as(None, module_path!(), &line(&shown), &line(&kept));
}

impl Serve {
    /// Why it ended.
    fn why(&self, e: &wasmtime::Error) -> Why {
        Why::ended(e, self.exceeded.load(Ordering::Relaxed), self.watch.cut())
    }

    async fn run(
        self,
        mut store: Store<PartState>,
        mut rx: mpsc::UnboundedReceiver<Req>,
        ready: oneshot::Sender<Result<(), Why>>,
    ) -> Why {
        let me = &self;
        let r = store
            .run_concurrent(
                async move |a: &Accessor<PartState>| -> Result<String, wasmtime::Error> {
                    let lifecycle = &me.lifecycle;
                    {
                        let _g = me.watch.begin(RENDER_LIMIT);
                        match lifecycle.call_init(a).await {
                            Ok(Ok(())) => {
                                let _ = ready.send(Ok(()));
                            }
                            Ok(Err(e)) => {
                                // What the plugin says itself is not for the files of the log.
                                let said = Fail::of(e).error;
                                let logged = aside(&said);
                                let _ = ready.send(Err(Why { said, logged }));
                                return Ok(STOPPED.into());
                            }
                            Err(e) => {
                                let _ = ready.send(Err(me.why(&e)));
                                return Err(e);
                            }
                        }
                    }
                    let mut calls: FuturesUnordered<BoxFuture<'_, Result<(), wasmtime::Error>>> =
                        FuturesUnordered::new();
                    let mut run = std::pin::pin!(async {
                        match lifecycle.call_run(a).await? {
                            Ok(()) => {}
                            Err(e) => log!("plugin: run failed: {}", aside(Fail::of(e).error)),
                        }
                        Ok::<_, wasmtime::Error>(())
                    });
                    let mut runs = true;
                    let (drain, mut done) = loop {
                        tokio::select! {
                            req = rx.recv() => match req {
                                // Given up before it took a call.
                                None => break (false, None),
                                Some(Req::Stop { drain, done }) => break (drain, Some(done)),
                                Some(req) => calls.push(Box::pin(me.handle(a, req))),
                            },
                            r = &mut run, if runs => {
                                runs = false;
                                r?;
                            }
                            Some(r) = calls.next() => r?,
                        }
                    };
                    // `stop` ends `run`. The calls go on meanwhile and, with `drain`, after: a call cannot be ended but
                    // with the store.
                    let until = tokio::time::Instant::now() + DRAIN;
                    let mut stop = std::pin::pin!(async {
                        let _g = me.watch.begin(STOP);
                        let _ = tokio::time::timeout(STOP, lifecycle.call_stop(a)).await;
                    });
                    let mut stops = true;
                    while stops || (drain && !calls.is_empty()) {
                        tokio::select! {
                            () = &mut stop, if stops => {
                                stops = false;
                                if let Some(done) = done.take() {
                                    let _ = done.send(());
                                }
                            }
                            r = &mut run, if runs => {
                                runs = false;
                                r?;
                            }
                            Some(r) = calls.next() => r?,
                            () = tokio::time::sleep_until(until), if !stops => break,
                        }
                    }
                    Ok(STOPPED.into())
                },
            )
            .await;
        match r {
            Ok(Ok(why)) => why.into(),
            Ok(Err(e)) | Err(e) => self.why(&e),
        }
    }

    /// Answers a call: with what it gave, or, when it ended the part, with why.
    fn answer<T>(&self, reply: Reply<T>, r: Result<Result<T, Fail>, wasmtime::Error>) -> Result<(), wasmtime::Error> {
        match r {
            Ok(r) => {
                let _ = reply.send(r);
                Ok(())
            }
            Err(e) => {
                let _ = reply.send(Err(Fail::user(self.why(&e).said)));
                Err(e)
            }
        }
    }

    async fn handle(&self, a: &Accessor<PartState>, req: Req) -> Result<(), wasmtime::Error> {
        match req {
            Req::Call {
                method,
                params,
                context,
                write,
                limit,
                reply,
            } => {
                let _g = self.watch.begin(limit);
                let context = a.with(|mut s| s.get().core.table.push(context))?;
                let call = a.with(|s| self.call.start_call_concurrent(s, (method, params, context)))?;
                let may_write = write.map(|(until, of)| self.groups.allow_write(call.group(), until, of));
                let r = self.call.finish_call_concurrent(a, call).await;
                // The tasks it leaves behind are of its group, and go on.
                drop(may_write);
                match r {
                    Ok((r,)) => {
                        let _ = reply.send(r.map_err(Fail::of));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e).said)));
                        return Err(e);
                    }
                }
            }
            Req::SessionStopped { session, reply } => {
                let _g = self.watch.begin(SESSION_STOP);
                let session = a.with(|mut s| s.get().core.table.push(session))?;
                match self.hooks.call_session_stopped(a, session).await {
                    Ok(n) => {
                        let _ = reply.send(Ok(n.map(|n| (n.title, n.body))));
                    }
                    Err(e) => {
                        let _ = reply.send(Err(Fail::user(self.why(&e).said)));
                        return Err(e);
                    }
                }
            }
            Req::Render { asked, view, reply } => {
                if asked.closed() {
                    return self.answer(reply, Ok(Err(Fail::user(CLOSED))));
                }
                let _g = self.watch.begin(RENDER_LIMIT);
                let r = match views::drawn_by(&view.app, self.ui.revision()) {
                    Ok(()) => self.ui.render(a, asked.instance, *view).await.map(Ok),
                    Err(e) => Ok(Err(Fail::user(e))),
                };
                self.answer(reply, r)?;
            }
            Req::Contributions {
                place,
                session,
                worktree,
                app,
                reply,
            } => {
                let _g = self.watch.begin(RENDER_LIMIT);
                let r = match views::drawn_by(&app, self.ui.revision()) {
                    Ok(()) => self.ui.contributions(a, place, session, worktree).await.map(Ok),
                    Err(e) => Ok(Err(Fail::user(e))),
                };
                self.answer(reply, r)?;
            }
            Req::Event {
                instance,
                place,
                event,
                request,
                reply,
            } => {
                let event = match views::Event::read(self.ui.revision(), &event) {
                    Ok(e) => e,
                    Err(e) => return self.answer(reply, Ok(Err(Fail::user(e)))),
                };
                let _g = self.watch.begin(HANDLE_LIMIT);
                let (permissions, api) = a.with(|mut s| {
                    let ctx = &s.get().ctx;
                    (ctx.permissions.clone(), ctx.api.clone())
                });
                let screen = Screen::of_event(permissions);
                let asked = screen.clone();
                let write = gasho_wasm_host::since(&api, SCREENS_WRITE_SINCE)
                    .then_some((&self.groups, Write { screen: true, request }));
                let r = match instance {
                    Some(i) => self.ui.handle(a, &i, event, screen, write).await,
                    None => {
                        let place = place.unwrap_or_default();
                        self.ui
                            .contribution_event(a, place, event, screen, write)
                            .await
                            .map(Some)
                    }
                };
                let r = r.map(|r| match r {
                    Some(r) => r.map(|()| asked.taken()).map_err(Fail::of),
                    None => Err(Fail::user(NO_VIEW)),
                });
                self.answer(reply, r)?;
            }
            Req::Close { instance } => self.ui.close(a, &instance).await?,
            Req::Changed { what, key } => {
                let _g = self.watch.begin(RENDER_LIMIT);
                self.lifecycle.call_changed(a, what, key).await?;
            }
            Req::Stop { .. } => {}
        }
        Ok(())
    }
}

/// What a part asked of a screen, as the protocol has it; none (and a line of the log) when it is not that.
fn screen_actions(actions: Vec<Value>) -> Option<Vec<PluginScreenAction>> {
    serde_json::from_value(Value::Array(actions))
        .map_err(|e| log!("plugin: what it asks of a screen cannot be told: {}", aside(e)))
        .ok()
}

/// A tree for the Gasho server: its revision, and itself.
pub fn tree_of(d: Drawn) -> Result<(Int, PluginAnyTree), String> {
    let tree = if d.revision == tree_2::REVISION {
        serde_json::from_value::<PluginTree2>(d.tree).map(PluginAnyTree::from)
    } else {
        serde_json::from_value::<PluginTree>(d.tree).map(PluginAnyTree::from)
    };
    Ok((Int(i64::from(d.revision)), tree.map_err(|e| e.to_string())?))
}

/// A view's context, from plugin.view.render's.
pub fn view_of(host: &dyn PartHost, v: &gasho_protocol::PluginViewContext, session: Option<Session>) -> ViewContext {
    let mut params: Vec<(String, String)> = v.params.clone().unwrap_or_default().into_iter().collect();
    params.sort();
    ViewContext {
        slot: v.slot.clone(),
        id: v.id.clone(),
        params,
        session,
        worktree: v
            .worktree
            .as_ref()
            .and_then(|p| host.worktrees().into_iter().find(|w| &w.path == p)),
        selected_text: v.selected_text.clone(),
        reply_text: v.reply_text.clone(),
        text_before: v.text_before.clone(),
        text_after: v.text_after.clone(),
        file_path: v.file_path.clone(),
        attachment: v.attachment.as_ref().and_then(|a| {
            let a = serde_json::to_value(a).ok()?;
            Some((
                a.get("name")?.as_str()?.to_string(),
                a.get("url")?.as_str()?.to_string(),
                a.get("mediaType").and_then(Value::as_str).map(str::to_string),
            ))
        }),
        drafts: v.drafts.clone().unwrap_or_default(),
        app: app_of(&v.app),
    }
}

/// GET <origin>/plugins/<id>/components/<sha256>, with this machine's credentials; the origin is the http(s) one of the
/// Gasho server whose WebSocket is `hub_url`.
pub fn http_fetch(hub_url: &str, machine_id: String, token: String) -> Fetch {
    let server = crate::config::server_url(hub_url);
    Arc::new(move |id: String, sha: String| {
        let url = server
            .as_ref()
            .map(|origin| format!("{origin}/plugins/{id}/components/{sha}"))
            .map_err(|e| format!("component を受け取れませんでした：{e}"));
        let auth = format!("Bearer {machine_id}.{token}");
        Box::pin(async move {
            let url = url?;
            tokio::task::spawn_blocking(move || {
                let agent = ureq::Agent::config_builder()
                    .http_status_as_error(false)
                    .timeout_global(Some(Duration::from_secs(120)))
                    .user_agent(format!("gasho-daemon/{}", crate::daemon::DAEMON_VERSION))
                    .build()
                    .new_agent();
                let mut res = agent
                    .get(&url)
                    .header("Authorization", &auth)
                    .call()
                    .map_err(|e| format!("component を受け取れませんでした：{e}"))?;
                match res.status().as_u16() {
                    200 => {}
                    s => return Err(format!("component を受け取れませんでした：HTTP {s}")),
                }
                res.body_mut()
                    .with_config()
                    .limit(MAX_COMPONENT)
                    .read_to_vec()
                    .map_err(|e| format!("component を受け取れませんでした：{e}"))
            })
            .await
            .map_err(|e| e.to_string())?
        })
    })
}

struct CheckHost;

impl PartHost for CheckHost {
    fn sessions(&self) -> Vec<Session> {
        Vec::new()
    }
    fn activity(&self, _id: &str) -> Activity {
        (None, None)
    }
    fn worktrees(&self) -> Vec<Worktree> {
        Vec::new()
    }
    fn folders(&self) -> Vec<String> {
        Vec::new()
    }
    fn program(&self, name: &str) -> String {
        name.into()
    }
    fn command(&self, _m: Value) -> BoxFuture<'static, CommandResult> {
        Box::pin(async {
            serde_json::from_value(json!({"ok": false, "error": "wasm-check"})).expect("a command.result")
        })
    }
    fn launch(&self, _options: LaunchOptions) -> BoxFuture<'static, CommandResult> {
        self.command(Value::Null)
    }
    fn remove_unused(&self, _options: RemoveUnused) -> BoxFuture<'static, Result<CommandResult, String>> {
        let r = self.command(Value::Null);
        Box::pin(async { Ok(r.await) })
    }
}

/// The most memory this process has had, in bytes.
fn max_rss() -> u64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return 0;
    }
    let rss = u64::try_from(u.ru_maxrss).unwrap_or(0);
    // Bytes on macOS, KiB on Linux.
    if cfg!(target_os = "macos") { rss } else { rss * 1024 }
}

/// `gasho-daemon wasm-check <component.wasm> [count]`: runs a component as a daemon part, in a folder of its own that is
/// removed after, calls its method "echo" and draws its view "ok", and says what it answered and how much memory it
/// took (the most this process had, before and after `count` parts, 1 when absent). For CI and a Mac with System
/// Integrity Protection on (the signed gasho-daemon of darwin-arm64 runs wasmtime's code: its entitlements,
/// scripts/gasho-daemon.entitlements) and for measuring.
pub fn check_main(args: &[String]) -> Result<std::process::ExitCode, String> {
    let file = args.first().ok_or("gasho-daemon wasm-check <component.wasm> [count]")?;
    let count: usize = args
        .get(1)
        .map_or(Ok(1), |c| c.parse().map_err(|_| "count は数です。"))?;
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let sha = cache::sha256_hex(&bytes);
    let dir = std::env::temp_dir().join(format!("gasho-wasm-check-{}", std::process::id()));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let before = max_rss();
    let r = rt.block_on(async {
        let bytes = Arc::new(bytes);
        let github = Arc::new(GitHubProxy::new("gh".into()));
        let plugins = WasmPlugins::new(WasmOptions {
            cache_dir: dir.join("cache"),
            data_dir: dir.join("data"),
            machine: MachineWire {
                id: "wasm-check".into(),
                name: "wasm-check".into(),
            },
            send: Arc::new(|_| {}),
            fetch: Arc::new(move |_, _| {
                let bytes = bytes.clone();
                Box::pin(async move { Ok(bytes.to_vec()) })
            }),
            host: Arc::new(CheckHost),
            attachments: Attachments::new(github.clone()),
            assets: Assets::new(dir.join("images")),
            github,
            changed: Arc::new(|| {}),
        });
        let entry = |n: usize| DaemonPluginEntry {
            hash: "0000000000000000".into(),
            id: format!("check-{n}"),
            run: true,
            session_stop: None,
            settings: Default::default(),
            shared: Default::default(),
            wasm: Some(gasho_protocol::DaemonPluginWasm {
                api: gasho_wasm_host::API.into(),
                commands: None,
                components: vec![gasho_protocol::PluginComponent {
                    part: PluginPartKind::Daemon,
                    sha256: sha.clone(),
                    size: 0_i64.into(),
                }],
                permissions: None,
            }),
        };
        plugins.update((0..count.max(1)).map(entry).collect());
        let started = Instant::now();
        loop {
            let st = plugins.status();
            if let Some(f) = st.iter().find(|s| s.state == DaemonPluginStatusState::Failed) {
                return Err(f.error.clone().unwrap_or_default());
            }
            if st.iter().all(|s| s.state == DaemonPluginStatusState::Running) {
                break;
            }
            if started.elapsed() > Duration::from_secs(120) {
                return Err("component が動き出しませんでした。".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let ran = started.elapsed();
        let echo = plugins
            .request(
                "check",
                "check-0",
                None,
                "echo".into(),
                Some(json!({"check": true})),
                Duration::from_secs(30),
                false,
                "app",
            )
            .await
            .map_err(|f| f.error)?;
        let view = ViewContext {
            slot: "session-panel".into(),
            id: "ok".into(),
            app: AppInfo {
                kind: "check".into(),
                revision: tree_2::REVISION,
                settings: "{}".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = plugins.render("check-0", "check".into(), view).await?.tree;
        plugins.stop_all().await;
        Ok(json!({"echo": echo, "tree": tree, "startedInMs": ran.as_millis() as u64}))
    });
    let after = max_rss();
    let _ = std::fs::remove_dir_all(&dir);
    let mut out = r?;
    out["parts"] = json!(count.max(1));
    out["maxRssBefore"] = json!(before);
    out["maxRssAfter"] = json!(after);
    println!("{out}");
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(test)]
pub(crate) mod tests;
