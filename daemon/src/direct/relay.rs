// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the Gasho server does between the screens and gasho-daemon (Gasho.Hub's go/internal/relay), for the screens
// connected directly and this one gasho-daemon, in the same messages (ClientToHub and HubToClient of protocol.ts): the
// state of the machine told to each screen, what a screen asks passed on and its answer given back, and what the person
// set kept (record.rs).
//
// The terminals are in relay/terminals.rs, and the latest version of gasho-daemon in relay/latest.rs.
//
// Not here, for a screen connected directly does without (docs/direct-connection.md): the plugins, the Senjus, Web Push
// and the update of the Gasho server. What asks for them is refused in words, not left without an answer.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use gasho_protocol::{HubToDaemon, OrchestrationSettings, SidebarItemsPrefs, WorktreeHeading};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

use super::commands::{self, cut};
use super::record::{self, Log, Record};
use super::{Direct, notify};
use crate::hub_client::{Hub, HubEvent};
use crate::js;
use crate::util::{js_len, non_empty, now_ms};
use crate::{log, log_warn};

mod latest;
mod terminals;

/// Who the record says asked, in place of the name of a device registered with the Gasho server.
const BY: &str = "direct";

const NO_ANSWER: &str = "working server から応答がありません。";
const READ_WITHIN: Duration = Duration::from_secs(15);
const NOT_ASKED_SO: &str = "読むものの指定が正しくありません。";
/// Claude Code is started to read the plan's usage.
const USAGE_WITHIN: Duration = Duration::from_secs(100);
/// How long after a change the log is written: many come together.
const LOG_AFTER: Duration = Duration::from_secs(2);
/// A screen that reads nothing is let go once this much waits for it, in bytes.
const MAX_WAITING: usize = 256 << 20;
const MAX_VIEWS: usize = 8;
const MAX_WATCHED: usize = 100;
/// The bytes of a sample of the hardware monitor at most (MonitorSample). A larger one is dropped.
const MAX_MONITOR_SAMPLE: usize = 16 * 1024;
const MAX_HEADINGS: usize = 100;
const MAX_SIDEBAR_ITEMS: usize = 200;
const MAX_SIDEBAR_ID: usize = 200;

const ONLY_WITH_HUB: &str = "中継サーバーを通さずにつないでいるあいだは使えません。中継サーバーに登録すると使えます。";
pub const BEING_HANDED: &str = "設定を中継サーバーに引き継いでいます。少し待ってから、もう一度操作してください。";

const AGENTS: [&str; 4] = ["claude", "codex", "antigravity", "qwen"];
/// The agents with defaults of their own (AgentDefaults).
const OTHER_AGENTS: [&str; 3] = ["codex", "antigravity", "qwen"];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const KINDS: [&str; 4] = ["done", "permission", "idle", "error"];
const TOOL_HOOKS: [&str; 3] = ["PreToolUse", "PostToolUse", "PostToolUseFailure"];

// The keys of the settings, which are the Gasho server's (meta of hub.db).
const DEFAULT_AGENT: &str = "default_agent";
const DEFAULT_EFFORT: &str = "default_effort";
const DEFAULT_MODEL: &str = "default_model";
const HOME_KINDS: &str = "home_notification_kinds";
const ORCHESTRATION: &str = "orchestration_settings";

/// What of the capabilities the screens are not told: what they do without here.
const NOT_TOLD: [&str; 4] = ["type", "canFollowHub", "canSenju", "canTakePluginCaller"];

/// What a screen is sent.
pub enum Out {
    Text(Arc<str>),
    /// The connection is closed, with this code and reason.
    Close(u16, String),
}

struct Screen {
    out: mpsc::UnboundedSender<Out>,
    /// The bytes sent and not yet written (serve.rs takes them off).
    waiting: Arc<std::sync::atomic::AtomicUsize>,
    /// It knows machine.sessions: it is told only the sessions that changed.
    takes_changes: bool,
    /// It asked for the usage of an account other than the default.
    takes_accounts: bool,
    /// The conversations it shows; None: it never said, and is told of all.
    watches: Option<HashSet<String>>,
    /// It shows the hardware monitor of this machine (monitor.watch).
    monitor: bool,
}

/// What a screen waits for.
struct Asked {
    screen: u64,
    /// What it is told when no answer comes.
    late: Value,
    /// What of the answer is as it was asked, not as it came (the screen's own requestId, say).
    said: Map<String, Value>,
}

/// A view of a session's browser a screen opened.
struct View {
    screen: u64,
    request_id: Value,
    session_id: Value,
    opened: bool,
}

/// Whose usage: an agent, and its account ("" for the default one).
type UsageKey = (String, String);

#[derive(Default)]
struct Usage {
    known: Value,
    reading: bool,
    answered: Option<i64>,
}

/// A part of a file Claude sent, or why there is none.
pub type Part = oneshot::Sender<Value>;

pub struct Relay {
    me: Weak<Direct>,
    hub: Hub,
    events: mpsc::UnboundedSender<HubEvent>,
    state_dir: PathBuf,
    pub record: Record,
    /// Why the record cannot be read: it is not written over then, and the direct way is not opened.
    pub broken: Option<String>,
    /// The settings are being handed over: none is changed meanwhile.
    pub handing: bool,
    log: Log,
    log_waits: bool,
    tool_hooks: Vec<Value>,
    machine: Value,
    /// The fields of the machine the last capabilities said.
    capabilities: Vec<String>,
    memory: Option<Value>,
    /// gasho-daemon was told to read for the hardware monitor.
    monitored: bool,
    usage: HashMap<UsageKey, Usage>,
    token_days: Option<BTreeMap<String, Value>>,
    screens: BTreeMap<u64, Screen>,
    asked: HashMap<String, Asked>,
    parts: HashMap<String, Part>,
    views: HashMap<String, View>,
    terminals: HashMap<String, terminals::Terminal>,
    /// Terminals that lost output are looked at again in a while.
    catching_up: bool,
    /// The latest version of gasho-daemon (LatestVersions); None: it is not looked up.
    latest: Option<Value>,
    gate: notify::Gate,
    last_id: u64,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

fn ok() -> Value {
    json!({ "ok": true })
}

pub fn failed(error: &str) -> Value {
    json!({ "ok": false, "error": error })
}

/// The id a screen gave what it asks; None: what it asks has no answer.
fn request_id(m: &Value) -> Option<Value> {
    m["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && js_len(id) <= 100)
        .map(Value::from)
}

fn is_word(s: &str, max: usize, more: &str) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c))
}

/// Whether `v` can be the default `field` ("model" or "effort") of an agent other than Claude Code.
fn is_agent_default(field: &str, v: &str) -> bool {
    match field {
        "effort" => is_word(v, 32, "_-") && v.starts_with(|c: char| c.is_ascii_lowercase()),
        _ => is_word(v, 100, "._:/@+()-"),
    }
}

/// The key of the default `field` of an agent other than Claude Code.
fn agent_key(agent: &str, field: &str) -> String {
    format!("default_{field}_{agent}")
}

impl Relay {
    pub fn new(
        me: Weak<Direct>,
        hub: Hub,
        events: mpsc::UnboundedSender<HubEvent>,
        state_dir: PathBuf,
        (record, broken): (Record, Option<String>),
        name: &str,
    ) -> Relay {
        let machine = json!({
            "id": record.machine_id, "name": name, "connected": true, "lastSeen": now_ms(),
            "daemonVersion": crate::daemon::DAEMON_VERSION, "sessions": [], "sessionsSeq": 0,
        });
        let log = record::read_log(&state_dir);
        let mut r = Relay {
            me,
            hub,
            events,
            state_dir,
            record,
            broken,
            handing: false,
            log,
            log_waits: false,
            tool_hooks: Vec::new(),
            machine,
            capabilities: Vec::new(),
            memory: None,
            monitored: false,
            usage: HashMap::new(),
            token_days: None,
            screens: BTreeMap::new(),
            asked: HashMap::new(),
            parts: HashMap::new(),
            views: HashMap::new(),
            terminals: HashMap::new(),
            catching_up: false,
            latest: latest::start(),
            gate: notify::Gate::default(),
            last_id: 0,
        };
        r.place_worktrees();
        r
    }

    fn id(&mut self) -> String {
        self.last_id += 1;
        format!("d{}", self.last_id)
    }

    /// Does `then` after a while, unless gasho-daemon has ended.
    fn after(&self, wait: Duration, then: impl FnOnce(&mut Relay) + Send + 'static) {
        let me = self.me.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            if let Some(d) = me.upgrade() {
                then(&mut d.relay.lock().unwrap());
            }
        });
    }

    // ---- gasho-daemon ----

    /// The direct way is open: gasho-daemon is told so as by the Gasho server's welcome, and the defaults.
    pub fn welcome(&mut self) {
        self.hub.opened();
        let _ = self.events.send(HubEvent::Ready);
        let name = self.machine["name"].clone();
        self.tell(json!({ "type": "machine.name", "name": name }));
        self.tell_launch_defaults();
        self.tell(json!({ "type": "agent.defaults", "defaults": self.agent_defaults() }));
        self.tell(json!({ "type": "orchestration.settings", "settings": self.orchestration() }));
    }

    /// The direct way is closed: the screens are, with this code and reason, and what was asked is forgotten.
    pub fn close(&mut self, code: u16, reason: &str) {
        self.hub.closed();
        self.end_monitor();
        for s in std::mem::take(&mut self.screens).into_values() {
            let _ = s.out.send(Out::Close(code, reason.into()));
        }
        self.asked.clear();
        self.parts.clear();
        self.views.clear();
        self.close_terminals(None);
        self.save_log();
    }

    /// A message of gasho-daemon's of this many bytes was taken.
    pub fn taken(&self, len: usize) {
        self.hub.taken(len);
    }

    /// Gives gasho-daemon a message of the Gasho server's; false: it knows none such.
    fn tell(&self, m: Value) -> bool {
        match serde_json::from_value::<HubToDaemon>(m) {
            Ok(HubToDaemon::Unrecognized) | Err(_) => false,
            Ok(m) => {
                let m = HubEvent::Message(Box::new(m), self.hub.connection());
                self.events.send(m).is_ok()
            }
        }
    }

    /// A message of gasho-daemon's (DaemonToHub).
    pub fn on_daemon(&mut self, mut m: Value) {
        self.machine["lastSeen"] = now_ms().into();
        let kind = text(&m, "type").to_string();
        match kind.as_str() {
            "sessions" => {
                if let Value::Array(list) = m["sessions"].take() {
                    self.take_sessions(list);
                }
            }
            "capabilities" => self.take_capabilities(m),
            "repos" => self.set_machine("repos", m["repos"].take()),
            "automations" => self.set_machine("automations", m["automations"].take()),
            "scheduledMessages" => self.set_machine("scheduledMessages", m["messages"].take()),
            "hook" => self.on_hook(m["event"].take()),
            "memory" => {
                self.memory = m.get("memory").filter(|v| v.is_object()).cloned();
                self.broadcast_of_machine(m);
            }
            "monitor" => self.on_monitor(&m["sample"]),
            "usage" => self.on_usage(&m),
            "token.days" => {
                let known = self.token_days.get_or_insert_default();
                for day in m["days"].as_array().into_iter().flatten() {
                    if let Some(at) = day[0].as_str() {
                        known.insert(at.into(), day[1].clone());
                    }
                }
                m["type"] = "token.days.update".into();
                self.broadcast_of_machine(m);
            }
            // A conversation's: to the screens that show it.
            "transcript.append" | "transcript.turn" => {
                let session = text(&m, "sessionId").to_string();
                m["machine"] = self.machine["id"].clone();
                self.send_to(&m, |s| s.watches.as_ref().is_none_or(|w| w.contains(&session)));
            }
            "automationRun" | "worktree.removed" | "setup.tool" => self.broadcast_of_machine(m),
            "command.result" | "transcript.page" | "git.graph" | "dir" | "file" => {
                m["machine"] = self.machine["id"].clone();
                self.on_answer(m);
            }
            "log.page" => self.on_answer(m),
            "media" => {
                if let Some(part) = self.parts.remove(text(&m, "requestId")) {
                    let _ = part.send(m);
                }
            }
            "worktree.name" => {
                let result = self.name_worktree(&m);
                self.tell(json!({
                    "type": "worktree.name.result", "requestId": m["requestId"], "result": result,
                }));
            }
            _ if kind.starts_with("browser.") => self.on_browser_event(&kind, m),
            _ if kind.starts_with("terminal.") => self.on_terminal_event(&kind, m),
            // The plugins' (plugin.*), which the screens do without.
            _ => {}
        }
    }

    fn take_capabilities(&mut self, m: Value) {
        let before = self.machine.clone();
        let Value::Object(said) = m else { return };
        let machine = self.machine.as_object_mut().expect("the machine is an object");
        for key in self.capabilities.drain(..) {
            machine.remove(&key);
        }
        for (key, v) in said {
            let told = match key.as_str() {
                // As the Gasho server has it: nothing but true says so.
                "canMonitor" | "canReadLogs" => v == Value::Bool(true),
                key => !NOT_TOLD.contains(&key) && !v.is_null(),
            };
            if told {
                machine.insert(key.clone(), v);
                self.capabilities.push(key);
            }
        }
        if before != self.machine {
            self.broadcast_machine();
        }
        self.tell_monitored();
    }

    fn set_machine(&mut self, key: &str, v: Value) {
        if self.machine[key] != v {
            self.machine[key] = v;
            self.broadcast_machine();
        }
    }

    /// The whole list of sessions: the screens are told those that changed.
    fn take_sessions(&mut self, mut list: Vec<Value>) {
        let Value::Array(before) = self.machine["sessions"].take() else {
            return;
        };
        let old: HashMap<&str, &Value> = before.iter().map(|s| (text(s, "sessionId"), s)).collect();
        let now = now_ms();
        for s in &mut list {
            let work = old.get(text(s, "sessionId")).map(|o| o["work"].clone());
            set_work(s, work.filter(Value::is_object), now);
            let asks = s.get_mut("permissionRequests").and_then(Value::as_array_mut);
            for r in asks.into_iter().flatten() {
                name_site(r);
            }
        }
        let changed: Vec<&Value> = list
            .iter()
            .filter(|s| old.get(text(s, "sessionId")) != Some(s))
            .collect();
        let same = changed.is_empty() && before.len() == list.len() && before == list;
        let seq = self.machine["sessionsSeq"].as_i64().unwrap_or_default();
        let ids: Vec<&Value> = list.iter().map(|s| &s["sessionId"]).collect();
        let diff = json!({
            "type": "machine.sessions", "machine": self.machine["id"], "seq": seq + 1, "ids": ids, "sessions": changed,
        });
        self.machine["sessions"] = list.into();
        if same {
            return;
        }
        self.machine["sessionsSeq"] = (seq + 1).into();
        self.send_to(&diff, |s| s.takes_changes);
        let whole = json!({ "type": "machine", "machine": self.machine });
        self.send_to(&whole, |s| !s.takes_changes);
    }

    fn on_hook(&mut self, mut event: Value) {
        if !event["sessionId"].is_string() || !event["event"].is_string() {
            return;
        }
        event["machine"] = self.machine["id"].clone();
        if TOOL_HOOKS.contains(&text(&event, "event")) {
            self.tool_hooks.push(event.clone());
            let over = self.tool_hooks.len().saturating_sub(record::MAX_EVENTS);
            self.tool_hooks.drain(..over);
        } else {
            self.log.events.push(event.clone());
            self.save_log_soon();
        }
        self.broadcast(&json!({ "type": "event", "event": event }));
        let session = commands::session_in(&self.machine, &event["sessionId"]).clone();
        // Gasho shows only the sessions it started; one known to be started elsewhere gets no notification.
        if session.is_object() && session["managed"] != true {
            return;
        }
        let id = crate::managed::random_uuid();
        let made = notify::of(text(&self.machine, "id"), &event, &session, id);
        let told = &self.log.notifications;
        let unread = |id: &str| told.iter().any(|n| n["id"] == id && n["read"] != true);
        if !self.gate.pass(&event, made.as_ref(), unread) {
            return;
        }
        if let Some(n) = made {
            self.log.notifications.push(n.clone());
            self.save_log_soon();
            self.broadcast(&json!({ "type": "notification", "notification": n }));
        }
    }

    // ---- the record and the log ----

    /// Changes the settings kept: `change` is made and written, or neither is. The answer to who asked.
    fn change(&mut self, what: &str, change: impl FnOnce(&mut Record) -> Result<(), String>) -> Result<(), String> {
        if self.handing {
            return Err(BEING_HANDED.into());
        }
        let mut next = self.record.clone();
        change(&mut next)?;
        self.keep(next).map_err(|e| {
            log!("direct: could not keep the settings: {e}");
            format!("{what}を保存できませんでした。ディスクの空きを確かめて、もう一度操作してください。")
        })
    }

    /// Writes the record, and goes by it once it is written.
    pub fn keep(&mut self, next: Record) -> Result<(), String> {
        if let Some(e) = &self.broken {
            return Err(e.clone());
        }
        if next != self.record {
            record::write(&self.state_dir, &next)?;
            self.record = next;
        }
        Ok(())
    }

    fn save_log_soon(&mut self) {
        if !self.log_waits {
            self.log_waits = true;
            self.after(LOG_AFTER, Relay::save_log);
        }
    }

    pub fn save_log(&mut self) {
        if std::mem::take(&mut self.log_waits) {
            self.log.trim(now_ms());
            if let Err(e) = record::write_log(&self.state_dir, &self.log) {
                log_warn!("direct: {e}");
            }
        }
    }

    /// Records what a screen asked, and tells every screen of it.
    fn audit(&mut self, kind: &str, session: &Value, summary: &str) {
        let session = session.as_str().unwrap_or_default();
        let now = now_ms();
        let event = json!({
            "machine": self.machine["id"], "sessionId": session, "event": format!("Gasho:{kind}"), "at": now,
            "summary": format!("{summary} (by {BY})"),
        });
        if kind == "session.input" {
            self.log.sent_at.push(now);
        }
        self.log.events.push(event.clone());
        self.log.operations.push(event.clone());
        self.save_log_soon();
        self.broadcast(&json!({ "type": "event", "event": event }));
    }

    // ---- the screens ----

    /// A screen has connected; `latest`: it takes the latest operations and when the inputs were sent, not two days of
    /// operations.
    pub fn join(
        &mut self,
        out: mpsc::UnboundedSender<Out>,
        waiting: Arc<std::sync::atomic::AtomicUsize>,
        latest: bool,
    ) -> u64 {
        self.log.trim(now_ms());
        self.look_up_latest(false);
        self.last_id += 1;
        let id = self.last_id;
        self.screens.insert(
            id,
            Screen {
                out,
                waiting,
                takes_changes: false,
                takes_accounts: false,
                watches: None,
                monitor: false,
            },
        );
        let mut events: Vec<&Value> = self.log.events.iter().chain(&self.tool_hooks).collect();
        events.sort_by_key(|e| e["at"].as_i64());
        let events = &events[events.len().saturating_sub(record::MAX_EVENTS)..];
        let operations = &self.log.operations;
        let from = if latest { operations.len().saturating_sub(20) } else { 0 };
        let operations = &operations[from..];
        let notifications: Vec<&Value> = self.log.notifications.iter().rev().collect();
        let machine = text(&self.machine, "id").to_string();
        let usage = self.usage.get(&("claude".into(), String::new()));
        let mut snapshot = json!({
            "type": "snapshot", "machines": [self.machine], "notifications": notifications, "events": events,
            "operations": operations, "server": self.server(), "heartbeat": true, "memory": {}, "usage": {},
        });
        if latest {
            snapshot["sentAt"] = json!(self.log.sent_at);
        }
        if let Some(latest) = &self.latest {
            snapshot["latest"] = latest.clone();
        }
        if let Some(memory) = &self.memory {
            snapshot["memory"][&machine] = memory.clone();
        }
        if let Some(u) = usage {
            snapshot["usage"][&machine] = u.known.clone();
        }
        self.send(id, &snapshot);
        id
    }

    /// A screen is gone: nothing is answered to it, and the views and terminals it opened are closed.
    pub fn leave(&mut self, id: u64) {
        self.screens.remove(&id);
        self.asked.retain(|_, a| a.screen != id);
        let mut views = Vec::new();
        self.views.retain(|view, v| {
            let stays = v.screen != id;
            if !stays {
                views.push(view.clone());
            }
            stays
        });
        for view in views {
            self.tell(json!({ "type": "browser.close", "view": view }));
        }
        self.close_terminals(Some(id));
        self.tell_monitored();
    }

    // The hardware monitor, by the rules of the Gasho server (Gasho.Hub's docs/monitor.md).

    /// Has gasho-daemon read this machine while a screen shows its monitor, and no longer. Who does is looked for anew
    /// among all the screens there are, and never counted up and down.
    fn tell_monitored(&mut self) {
        let can = self.machine["canMonitor"] == Value::Bool(true);
        let shown = can && self.screens.values().any(|s| s.monitor);
        if shown && !self.monitored {
            self.monitored = true;
            self.tell(json!({ "type": "monitor.set", "on": true }));
        } else if !shown {
            self.end_monitor();
        }
    }

    /// Nothing is read any longer, and the screens that still show it are told that no sample follows.
    fn end_monitor(&mut self) {
        if std::mem::take(&mut self.monitored) {
            self.tell(json!({ "type": "monitor.set", "on": false }));
            self.send_to(
                &json!({ "type": "machine.monitor", "machine": self.machine["id"] }),
                |s| s.monitor,
            );
        }
    }

    fn on_monitor(&self, sample: &Value) {
        if !self.monitored {
            // It was on its way as the last screen went, or gasho-daemon reads for none.
            self.tell(json!({ "type": "monitor.set", "on": false }));
        } else if sample["at"].is_number() && sample.to_string().len() <= MAX_MONITOR_SAMPLE {
            self.send_to(
                &json!({ "type": "machine.monitor", "machine": self.machine["id"], "sample": sample }),
                |s| s.monitor,
            );
        }
    }

    fn write(&self, s: &Screen, text: &Arc<str>) {
        use std::sync::atomic::Ordering;
        let waiting = s.waiting.fetch_add(text.len(), Ordering::SeqCst);
        let out = if waiting > MAX_WAITING {
            Out::Close(1013, "too much waits to be read".into())
        } else {
            Out::Text(text.clone())
        };
        let _ = s.out.send(out);
    }

    fn send(&self, screen: u64, m: &Value) {
        if let Some(s) = self.screens.get(&screen) {
            self.write(s, &m.to_string().into());
        }
    }

    fn send_to(&self, m: &Value, which: impl Fn(&Screen) -> bool) {
        let mut told: Option<Arc<str>> = None;
        for s in self.screens.values().filter(|s| which(s)) {
            let text = told.get_or_insert_with(|| m.to_string().into());
            self.write(s, text);
        }
    }

    fn broadcast(&self, m: &Value) {
        self.send_to(m, |_| true);
    }

    fn broadcast_machine(&self) {
        self.broadcast(&json!({ "type": "machine", "machine": self.machine }));
    }

    /// A message of gasho-daemon's told to every screen as it is, with its machine.
    fn broadcast_of_machine(&self, mut m: Value) {
        m["machine"] = self.machine["id"].clone();
        self.broadcast(&m);
    }

    fn broadcast_server(&self) {
        self.broadcast(&json!({ "type": "server", "server": self.server() }));
    }

    /// A message of a screen's (ClientToHub).
    pub fn on_screen(&mut self, screen: u64, m: Value) {
        if !self.screens.contains_key(&screen) {
            return;
        }
        let kind = text(&m, "type").to_string();
        match kind.as_str() {
            "ping" => self.send(screen, &json!({ "type": "pong" })),
            "features" => {
                let changes = m["features"]
                    .as_array()
                    .is_some_and(|f| f.contains(&"machine.sessions".into()));
                if let Some(s) = self.screens.get_mut(&screen) {
                    s.takes_changes = changes;
                }
            }
            "machine.get" if self.is_this(&m) => {
                self.send(screen, &json!({ "type": "machine", "machine": self.machine }));
            }
            "transcript.watch" => {
                let Some(list) = m["sessions"].as_array().filter(|l| l.len() <= MAX_WATCHED) else {
                    return;
                };
                let shown = list
                    .iter()
                    .filter(|s| self.is_this(s))
                    .map(|s| text(s, "sessionId").to_string())
                    .collect();
                if let Some(s) = self.screens.get_mut(&screen) {
                    s.watches = Some(shown);
                }
            }
            "monitor.watch" => {
                let shows = match m.get("machine") {
                    None => false,
                    // Another one is not here, and takes the place of this one all the same.
                    Some(Value::String(id)) if !id.is_empty() => self.is_this(&m),
                    // What is no machine is not taken: the screen keeps what it said.
                    Some(_) => return,
                };
                if let Some(s) = self.screens.get_mut(&screen) {
                    s.monitor = shows;
                }
                self.tell_monitored();
            }
            "transcript.get" | "git.graph.get" | "dir.get" | "file.get" => self.read(screen, &kind, m),
            "log.get" => self.read_log(screen, m),
            "notification.read" => {
                let Some(ids) = m["ids"].as_array() else { return };
                for n in &mut self.log.notifications {
                    if ids.contains(&n["id"]) {
                        n["read"] = true.into();
                    }
                }
                self.save_log_soon();
                self.broadcast(&json!({ "type": "notification.read", "ids": ids }));
            }
            "usage.get" if self.is_this(&m) => self.read_usage(screen, &m),
            "token.days.get" => {
                let mut days = json!({});
                if let Some(known) = &self.token_days {
                    days[text(&self.machine, "id")] = known.iter().map(|(at, n)| json!([at, n])).collect();
                }
                let reported = self.token_days.is_some();
                self.send(
                    screen,
                    &json!({ "type": "token.days", "days": days, "reported": reported }),
                );
            }
            "defaultAgent.set"
            | "defaultEffort.set"
            | "defaultModel.set"
            | "agentDefault.set"
            | "homeNotificationKinds.set"
            | "sidebarItems.set"
            | "orchestration.set"
            | "heading.add"
            | "heading.rename"
            | "heading.move"
            | "heading.remove"
            | "worktree.place"
            | "worktree.name" => {
                if let Some(rid) = request_id(&m) {
                    let result = self.set(&kind, &m);
                    self.send(
                        screen,
                        &json!({ "type": "server.result", "requestId": rid, "result": result }),
                    );
                }
            }
            "hub.update" | "server.channel.set" | "senju.policy.set" | "senju.update" => {
                self.refuse(screen, "server.result", &m, |m| m["result"] = failed(ONLY_WITH_HUB));
            }
            "plugin.enable" | "plugin.setting" | "plugin.shared" | "plugin.install" | "plugin.update"
            | "plugin.remove" => {
                self.refuse(screen, "plugin.result", &m, |m| m["result"] = failed(ONLY_WITH_HUB));
            }
            "plugin.request" => self.refuse(screen, "plugin.response", &m, |m| m["error"] = ONLY_WITH_HUB.into()),
            "plugin.view.render" | "plugin.view.contributions" => {
                self.refuse(screen, "plugin.view.tree", &m, |m| m["error"] = ONLY_WITH_HUB.into());
            }
            "plugin.view.event" => {
                self.refuse(screen, "plugin.view.result", &m, |m| m["error"] = ONLY_WITH_HUB.into());
            }
            "latest.check" => self.look_up_latest(true),
            _ if kind.starts_with("terminal.") => self.on_terminal(screen, &kind, &m),
            "browser.open" => self.open_view(screen, m),
            _ if kind.starts_with("browser.") => self.on_view(screen, &kind, m),
            "screen.grant" | "screen.revoke" => {
                self.answer(screen, &m, failed(ONLY_WITH_HUB));
            }
            _ if commands::is_command(&kind) => self.command(screen, &kind, m),
            // presence, push.*, plugin.catalog.get: nothing to do or to answer here.
            _ => {}
        }
    }

    fn is_this(&self, m: &Value) -> bool {
        m["machine"] == self.machine["id"]
    }

    /// Answers what a screen does without here with a message `kind`, which `why` tells the reason.
    fn refuse(&self, screen: u64, kind: &str, m: &Value, why: impl FnOnce(&mut Value)) {
        if let Some(rid) = request_id(m) {
            let mut answer = json!({ "type": kind, "requestId": rid });
            why(&mut answer);
            self.send(screen, &answer);
        }
    }

    /// Answers a screen's command.
    fn answer(&self, screen: u64, m: &Value, result: Value) {
        self.send(
            screen,
            &json!({
                "type": "command.result", "requestId": m["requestId"], "machine": m["machine"], "result": result,
            }),
        );
    }

    fn command(&mut self, screen: u64, kind: &str, mut m: Value) {
        if !self.is_this(&m) {
            return self.answer(screen, &m, failed("この working server はオフラインです。"));
        }
        let session = commands::session_in(&self.machine, &m["sessionId"]);
        let request = commands::request_in(session, &m["permissionId"]);
        if let Err(e) = commands::check(kind, &m, request) {
            return self.answer(screen, &m, failed(&e));
        }
        if kind == "session.launch" && matches!(text(&m, "agent"), "" | "claude") {
            self.add_defaults(&mut m);
        }
        let rid = self.id();
        let said = json!({ "requestId": m["requestId"] });
        let mut late = json!({
            "type": "command.result", "machine": m["machine"], "result": failed(NO_ANSWER),
        });
        late["requestId"] = m["requestId"].clone();
        let summary = commands::summary(kind, &m, &self.machine);
        let session = m["sessionId"].clone();
        let asked = json!({ "requestId": m["requestId"], "machine": m["machine"] });
        let cmd = m.as_object_mut().expect("a command is an object");
        cmd.remove("machine");
        cmd.insert("requestId".into(), rid.clone().into());
        if !self.tell(m) {
            return self.answer(
                screen,
                &asked,
                failed("命令の形が正しくないか、この gasho-daemon の知らない命令です。"),
            );
        }
        if !commands::only_lists(kind) {
            self.audit(kind, &session, &summary);
        }
        self.wait_for(rid, screen, late, said, commands::answered_within(kind));
    }

    /// The defaults a session of Claude Code starts with, where the screen named none.
    fn add_defaults(&self, m: &mut Value) {
        if let Some(effort) = self
            .record
            .meta
            .get(DEFAULT_EFFORT)
            .filter(|_| m.get("effort").is_none())
        {
            m["effort"] = effort.as_str().into();
        }
        let pro = self.machine["claudeSubscriptionType"] == "pro";
        if let Some(model) = self.record.meta.get(DEFAULT_MODEL)
            && m.get("model").is_none()
            && !(pro && model == "fable")
        {
            m["model"] = model.as_str().into();
        }
    }

    /// Keeps what a screen asked until it is answered, or told `late` when it is not in time.
    fn wait_for(&mut self, rid: String, screen: u64, late: Value, said: Value, wait: Duration) {
        let Value::Object(said) = said else { return };
        self.asked.insert(rid.clone(), Asked { screen, late, said });
        self.after(wait, move |r| {
            if let Some(a) = r.asked.remove(&rid) {
                r.send(a.screen, &a.late);
            }
        });
    }

    /// gasho-daemon's answer to what a screen asked.
    fn on_answer(&mut self, mut m: Value) {
        let Some(a) = self.asked.remove(text(&m, "requestId")) else {
            return;
        };
        let answer = m.as_object_mut().expect("a message is an object");
        answer.remove("requestId");
        answer.extend(a.said);
        self.send(a.screen, &m);
    }

    /// Reads of a session, answered by gasho-daemon with a message of its own.
    fn read(&mut self, screen: u64, kind: &str, mut m: Value) {
        let answer = match kind {
            "transcript.get" => "transcript.page",
            "git.graph.get" => "git.graph",
            "dir.get" => "dir",
            _ => "file",
        };
        let mut said = json!({ "sessionId": m["sessionId"] });
        for key in ["repo", "path"] {
            if let Some(v) = m.get(key) {
                said[key] = v.clone();
            }
        }
        let mut late = said.clone();
        late["type"] = answer.into();
        late["machine"] = m["machine"].clone();
        late["error"] = NO_ANSWER.into();
        if answer == "transcript.page" {
            late["entries"] = json!([]);
            late["start"] = 0.into();
            late["total"] = 0.into();
            let limit = m["limit"].as_i64().unwrap_or(1);
            m["limit"] = limit.clamp(1, 500).into();
        }
        let wrong = if !self.is_this(&m) {
            Some("この working server はオフラインです。".to_string())
        } else if matches!(answer, "dir" | "file") {
            commands::file_path(&m["path"], answer == "file").err()
        } else {
            None
        };
        if let Some(e) = wrong {
            late["error"] = e.into();
            return self.send(screen, &late);
        }
        let rid = self.id();
        let ask = m.as_object_mut().expect("a message is an object");
        ask.remove("machine");
        ask.insert("requestId".into(), rid.clone().into());
        if !self.tell(m) {
            late["error"] = NOT_ASKED_SO.into();
            return self.send(screen, &late);
        }
        self.wait_for(rid, screen, late, said, READ_WITHIN);
    }

    /// A page of a log: of this gasho-daemon's alone. Neither the record of what was done nor the log says that it was
    /// read: a screen that shows the log would fill it.
    fn read_log(&mut self, screen: u64, mut m: Value) {
        let Some(said) = request_id(&m) else { return };
        let refused = |reason: &str, error: &str| {
            let mut page = json!({ "type": "log.page", "requestId": said, "lines": [] });
            page["reason"] = reason.into();
            page["error"] = error.into();
            page
        };
        match text(&m, "target") {
            "daemon" if self.is_this(&m) => {}
            "hub" | "senju" => return self.send(screen, &refused("unsupported", ONLY_WITH_HUB)),
            _ => return self.send(screen, &refused("invalid", NOT_ASKED_SO)),
        }
        let rid = self.id();
        let ask = m.as_object_mut().expect("a message is an object");
        ask.remove("target");
        ask.remove("machine");
        ask.insert("requestId".into(), rid.clone().into());
        if !self.tell(m) {
            return self.send(screen, &refused("invalid", NOT_ASKED_SO));
        }
        let late = refused("timeout", NO_ANSWER);
        self.wait_for(rid, screen, late, json!({ "requestId": said }), READ_WITHIN);
    }

    /// Asks gasho-daemon for a part of a file Claude sent in a session: its answer (the message media), or null when
    /// none came in time.
    pub fn part(&mut self, session: &str, path: &str, offset: u64, length: u64) -> oneshot::Receiver<Value> {
        let (tx, rx) = oneshot::channel();
        let rid = self.id();
        let ask = json!({
            "type": "media.get", "requestId": rid, "sessionId": session, "path": path, "offset": offset,
            "length": length,
        });
        if self.tell(ask) {
            self.parts.insert(rid.clone(), tx);
            self.after(READ_WITHIN, move |r| {
                r.parts.remove(&rid);
            });
        }
        rx
    }

    // ---- the usage of the plans ----

    fn read_usage(&mut self, screen: u64, m: &Value) {
        let agent = non_empty(m, "agent").unwrap_or("claude").to_string();
        let key: UsageKey = (agent, text(m, "account").into());
        let is_default = key.0 == "claude" && key.1.is_empty();
        if !is_default && let Some(s) = self.screens.get_mut(&screen) {
            s.takes_accounts = true;
        }
        let can = self.machine["canReadUsage"] == true;
        let u = self.usage.entry(key.clone()).or_default();
        let mut max_age = m["maxAgeMs"].as_i64().unwrap_or_default().max(0);
        if u.known.get("error").is_some() {
            max_age = max_age.min(60_000);
        }
        let young = u.answered.is_some_and(|at| now_ms() - at < max_age);
        if u.reading || !can || young {
            if !is_default && u.known.is_object() {
                let known = u.known.clone();
                self.send(screen, &self.usage_message(&key, known));
            }
            return;
        }
        let mut ask = json!({ "type": "usage.get" });
        if !is_default {
            ask["agent"] = key.0.clone().into();
            if !key.1.is_empty() {
                ask["account"] = key.1.clone().into();
            }
        }
        if !self.tell(ask) {
            return;
        }
        let u = self.usage.entry(key.clone()).or_default();
        u.reading = true;
        if !u.known.is_object() {
            u.known = json!({});
        }
        u.known["reading"] = true.into();
        let started = now_ms();
        u.answered = Some(started);
        self.tell_usage(&key);
        self.after(USAGE_WITHIN, move |r| {
            let late = r
                .usage
                .get(&key)
                .is_some_and(|u| u.reading && u.answered == Some(started));
            if late {
                r.usage_failed(&key, "使用量の上限を、時間内に読めませんでした。");
            }
        });
    }

    fn on_usage(&mut self, m: &Value) {
        let agent = non_empty(m, "agent").unwrap_or("claude").to_string();
        let field = usage_field(&agent);
        let key = (agent, text(m, "account").to_string());
        if !m[field].is_object() {
            let why = non_empty(m, "error").unwrap_or("使用量の上限を読めませんでした。");
            return self.usage_failed(&key, why);
        }
        let known = json!({ field: m[field] });
        self.usage.insert(
            key.clone(),
            Usage {
                known,
                reading: false,
                answered: Some(now_ms()),
            },
        );
        self.tell_usage(&key);
    }

    fn usage_failed(&mut self, key: &UsageKey, why: &str) {
        let field = usage_field(&key.0);
        let u = self.usage.entry(key.clone()).or_default();
        let mut known = json!({ "error": cut(why, 300) });
        if let Some(last) = u.known.get(field) {
            known[field] = last.clone();
        }
        u.known = known;
        u.reading = false;
        u.answered = Some(now_ms());
        self.tell_usage(key);
    }

    fn usage_message(&self, key: &UsageKey, known: Value) -> Value {
        let mut m = json!({ "type": "machine.usage", "machine": self.machine["id"], "usage": known });
        if key.0 != "claude" || !key.1.is_empty() {
            m["agent"] = key.0.clone().into();
            if !key.1.is_empty() {
                m["account"] = key.1.clone().into();
            }
        }
        m
    }

    fn tell_usage(&self, key: &UsageKey) {
        let Some(u) = self.usage.get(key) else { return };
        let m = self.usage_message(key, u.known.clone());
        let is_default = key.0 == "claude" && key.1.is_empty();
        self.send_to(&m, |s| is_default || s.takes_accounts);
    }

    // ---- what the person sets ----

    fn meta(&self, key: &str) -> Option<&str> {
        self.record.meta.get(key).map(String::as_str)
    }

    fn home_kinds(&self) -> Value {
        self.meta(HOME_KINDS)
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_else(|| json!(KINDS))
    }

    fn agent_defaults(&self) -> Value {
        let mut all = json!({});
        for agent in OTHER_AGENTS {
            for field in ["model", "effort"] {
                if let Some(v) = self.meta(&agent_key(agent, field)) {
                    all[agent][field] = v.into();
                }
            }
        }
        all
    }

    fn orchestration(&self) -> Value {
        self.meta(ORCHESTRATION)
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_else(|| json!({}))
    }

    fn tell_launch_defaults(&self) {
        let mut m = json!({ "type": "launch.defaults" });
        for (field, key) in [("effort", DEFAULT_EFFORT), ("model", DEFAULT_MODEL)] {
            if let Some(v) = self.meta(key) {
                m[field] = v.into();
            }
        }
        self.tell(m);
    }

    /// What stands in place of the Gasho server (ServerInfo): gasho-daemon itself, which a screen updates as its machine's.
    fn server(&self) -> Value {
        let mut s = json!({
            "version": crate::daemon::DAEMON_VERSION,
            "update": { "canUpdate": false, "reason": ONLY_WITH_HUB },
            "defaultAgent": self.meta(DEFAULT_AGENT).unwrap_or("claude"),
            "homeNotificationKinds": self.home_kinds(),
            "headings": self.record.headings(),
            "agentDefaults": self.agent_defaults(),
            "orchestration": self.orchestration(),
        });
        for (field, key) in [("defaultEffort", DEFAULT_EFFORT), ("defaultModel", DEFAULT_MODEL)] {
            if let Some(v) = self.meta(key) {
                s[field] = v.into();
            }
        }
        if let Some(items) = &self.record.sidebar_items {
            s["sidebarItems"] = json!(items);
        }
        s
    }

    /// Keeps the setting `key`; None: it goes back to none.
    fn set_meta(&mut self, what: &str, key: &str, v: Option<String>) -> Result<(), String> {
        self.change(what, |r| {
            match v {
                Some(v) => r.meta.insert(key.into(), v),
                None => r.meta.remove(key),
            };
            Ok(())
        })
    }

    /// What a screen sets, once every screen was told: the result.
    fn set(&mut self, kind: &str, m: &Value) -> Value {
        if kind == "worktree.name" {
            return if self.is_this(m) {
                self.name_worktree(m)
            } else {
                failed("working server が見つかりません。")
            };
        }
        if kind.starts_with("heading.") || kind == "worktree.place" {
            return self.set_heading(kind, m);
        }
        let done = match kind {
            "defaultAgent.set" => match text(m, "agent") {
                agent if AGENTS.contains(&agent) => {
                    self.set_meta("既定のエージェント", DEFAULT_AGENT, Some(agent.into()))
                }
                _ => Err("エージェントの指定が正しくありません。".into()),
            },
            "defaultEffort.set" => match m.get("effort") {
                None => self.set_meta("既定の Effort", DEFAULT_EFFORT, None),
                Some(Value::String(e)) if EFFORTS.contains(&e.as_str()) => {
                    self.set_meta("既定の Effort", DEFAULT_EFFORT, Some(e.clone()))
                }
                Some(_) => Err("Effort の指定が正しくありません。".into()),
            },
            "defaultModel.set" => match m.get("model") {
                None => self.set_meta("既定のモデル", DEFAULT_MODEL, None),
                Some(Value::String(v)) if is_word(v, 100, "._-") => {
                    let model = Some(v.clone()).filter(|v| v != "default");
                    self.set_meta("既定のモデル", DEFAULT_MODEL, model)
                }
                Some(_) => Err("モデルの指定が正しくありません。".into()),
            },
            "agentDefault.set" => self.set_agent_default(m),
            "homeNotificationKinds.set" => match m["kinds"].as_array() {
                Some(list) if list.iter().all(|k| k.as_str().is_some_and(|k| KINDS.contains(&k))) => {
                    let kinds: Vec<&str> = KINDS.into_iter().filter(|k| list.contains(&Value::from(*k))).collect();
                    self.set_meta("ホームの通知の種類", HOME_KINDS, Some(json!(kinds).to_string()))
                }
                _ => Err("通知の種類の指定が正しくありません。".into()),
            },
            "sidebarItems.set" => sidebar_ids(&m["order"], false)
                .and_then(|order| Ok((order, sidebar_ids(&m["hidden"], true)?)))
                .and_then(|(order, hidden)| {
                    let items = SidebarItemsPrefs { hidden, order };
                    let changed = !items.hidden.is_empty() || !items.order.is_empty();
                    self.change("サイドバーの項目", |r| {
                        r.sidebar_items = changed.then_some(items);
                        Ok(())
                    })
                }),
            _ => self.set_orchestration(&m["settings"]),
        };
        if let Err(e) = done {
            return failed(&e);
        }
        self.broadcast_server();
        match kind {
            "defaultEffort.set" | "defaultModel.set" => self.tell_launch_defaults(),
            "agentDefault.set" => {
                self.tell(json!({ "type": "agent.defaults", "defaults": self.agent_defaults() }));
            }
            "orchestration.set" => {
                self.tell(json!({ "type": "orchestration.settings", "settings": self.orchestration() }));
            }
            _ => {}
        }
        ok()
    }

    fn set_agent_default(&mut self, m: &Value) -> Result<(), String> {
        let (agent, field) = (text(m, "agent"), text(m, "field"));
        if !OTHER_AGENTS.contains(&agent) {
            return Err("エージェントの指定が正しくありません。".into());
        }
        if !matches!(field, "model" | "effort") {
            return Err("既定の項目の指定が正しくありません。".into());
        }
        let v = match m.get("value") {
            None => None,
            Some(Value::String(v)) if is_agent_default(field, v) => Some(v.clone()),
            Some(_) if field == "effort" => return Err("Effort の指定が正しくありません。".into()),
            Some(_) => return Err("モデルの指定が正しくありません。".into()),
        };
        self.set_meta("エージェントの既定", &agent_key(agent, field), v)
    }

    /// The settings of the orchestration, as a whole: kept as the screen gave them, once they are read as gasho-daemon
    /// reads them.
    fn set_orchestration(&mut self, settings: &Value) -> Result<(), String> {
        let read = serde_json::from_value::<OrchestrationSettings>(settings.clone());
        if !settings.is_object() || read.is_err() {
            return Err("オーケストレーションの設定の指定が正しくありません。".into());
        }
        let kept = Some(settings.to_string()).filter(|t| t != "{}");
        self.set_meta("オーケストレーションの設定", ORCHESTRATION, kept)
    }

    fn set_heading(&mut self, kind: &str, m: &Value) -> Value {
        const NONE: &str = "見出しが見つかりません。";
        let id = text(m, "id");
        let titled = || commands::heading_title(&m["title"]);
        let at = |list: &[WorktreeHeading]| list.iter().position(|h| h.id == id).ok_or(NONE.to_string());
        let mut result = ok();
        let done = match kind {
            "heading.add" => titled().and_then(|title| {
                let added = new_heading_id(&self.record.headings());
                result["headingId"] = added.clone().into();
                self.change("見出し", |r| {
                    let mut list = r.headings();
                    if list.len() >= MAX_HEADINGS {
                        return Err(format!("見出しは{MAX_HEADINGS}個までです。"));
                    }
                    list.push(WorktreeHeading { id: added, title });
                    r.headings = Some(list);
                    Ok(())
                })
            }),
            "heading.rename" => titled().and_then(|title| {
                self.change("見出し", |r| {
                    let mut list = r.headings();
                    let i = at(&list)?;
                    list[i].title = title;
                    r.headings = Some(list);
                    Ok(())
                })
            }),
            "heading.move" => match m["delta"].as_i64() {
                Some(delta @ (-1 | 1)) => self.change("見出し", |r| {
                    let mut list = r.headings();
                    let i = at(&list)?;
                    if let Some(j) = i.checked_add_signed(delta as isize).filter(|j| *j < list.len()) {
                        list.swap(i, j);
                        r.headings = Some(list);
                    }
                    Ok(())
                }),
                _ => Err("並べ替えの向きが正しくありません。".into()),
            },
            "heading.remove" => self.change("見出し", |r| {
                let mut list = r.headings();
                let i = at(&list)?;
                list.remove(i);
                r.headings = Some(list);
                r.worktree_headings.retain(|_, h| h.as_str() != id);
                Ok(())
            }),
            _ => self.place(m),
        };
        if let Err(e) = done {
            return failed(&e);
        }
        if kind != "worktree.place" {
            self.broadcast_server();
        }
        if self.place_worktrees() {
            self.broadcast_machine();
        }
        result
    }

    /// Puts a worktree in a heading, or takes it out (worktree.place without one).
    fn place(&mut self, m: &Value) -> Result<(), String> {
        if !self.is_this(m) {
            return Err("working server が見つかりません。".into());
        }
        commands::folder(&m["path"])?;
        let path = text(m, "path").to_string();
        let heading = m["heading"].as_str().map(str::to_string);
        self.change("worktree を入れた見出し", |r| {
            match heading {
                None => r.worktree_headings.remove(&path),
                Some(h) if r.headings().iter().any(|x| x.id == h) => r.worktree_headings.insert(path, h),
                Some(_) => return Err("見出しが見つかりません。".into()),
            };
            Ok(())
        })
    }

    fn name_worktree(&mut self, m: &Value) -> Value {
        let named = commands::folder(&m["path"])
            .and_then(|()| commands::worktree_name(&m["name"]))
            .and_then(|name| {
                let path = text(m, "path").to_string();
                self.change("worktree の名前", |r| {
                    if name.is_empty() {
                        r.worktree_names.remove(&path);
                    } else {
                        r.worktree_names.insert(path, name);
                    }
                    Ok(())
                })
            });
        if let Err(e) = named {
            return failed(&e);
        }
        if self.place_worktrees() {
            self.broadcast_machine();
        }
        ok()
    }

    /// Puts the headings and the names of the worktrees kept on the machine; whether they changed it.
    fn place_worktrees(&mut self) -> bool {
        let mut changed = false;
        for (key, kept) in [
            ("worktreeHeadings", &self.record.worktree_headings),
            ("worktreeNames", &self.record.worktree_names),
        ] {
            let now = (!kept.is_empty()).then(|| json!(kept));
            if self.machine.get(key) == now.as_ref() {
                continue;
            }
            changed = true;
            match now {
                Some(v) => self.machine[key] = v,
                None => {
                    self.machine.as_object_mut().expect("an object").remove(key);
                }
            }
        }
        changed
    }

    // ---- the sessions' browsers ----

    fn open_view(&mut self, screen: u64, mut m: Value) {
        let Some(rid) = request_id(&m) else { return };
        let machine = m["machine"].clone();
        let not_opened = |reason: &str, error: &str| {
            json!({
                "type": "browser.opened", "requestId": rid, "machine": machine, "reason": reason, "error": error,
            })
        };
        if !self.is_this(&m) {
            return self.send(screen, &not_opened("offline", "この working server はオフラインです。"));
        }
        if self.views.values().filter(|v| v.screen == screen).count() >= MAX_VIEWS {
            let e = format!("1 つの画面で開けるブラウザーは {MAX_VIEWS} までです。");
            return self.send(screen, &not_opened("limit", &e));
        }
        let view = self.id();
        let session_id = m["sessionId"].clone();
        let ask = m.as_object_mut().expect("a message is an object");
        ask.remove("machine");
        ask.remove("requestId");
        ask.insert("view".into(), view.clone().into());
        if !self.tell(m) {
            return self.send(screen, &not_opened("invalid", "ブラウザーへの指定が正しくありません。"));
        }
        let late = not_opened("timeout", NO_ANSWER);
        self.views.insert(
            view.clone(),
            View {
                screen,
                request_id: rid,
                session_id: session_id.clone(),
                opened: false,
            },
        );
        self.audit_view("browser.open", &session_id, "");
        self.after(READ_WITHIN, move |r| {
            if r.views.get(&view).is_some_and(|v| !v.opened) {
                r.views.remove(&view);
                r.send(screen, &late);
                r.tell(json!({ "type": "browser.close", "view": view }));
            }
        });
    }

    /// Records what the person did with a view or a terminal: never what is typed, selected or shown.
    fn audit_view(&mut self, kind: &str, session_id: &Value, what: &str) {
        let session = commands::session_in(&self.machine, session_id);
        let place = non_empty(session, "cwd").or(session_id.as_str()).unwrap_or_default();
        let summary = format!("{} {what}", cut(place, 300));
        self.audit(kind, session_id, js::trim(&summary));
    }

    /// What a screen does with a view it opened (BrowserViewCommand).
    fn on_view(&mut self, screen: u64, kind: &str, m: Value) {
        let view = text(&m, "view").to_string();
        let mine = self.views.get(&view).filter(|v| v.screen == screen);
        // Closing a view and saying its frames came may cross with its end: nothing to tell then.
        let quiet = matches!(kind, "browser.close" | "browser.frame.ack");
        let wrong = match mine {
            None => Some("このブラウザーは、この画面で開いたものではありません。"),
            Some(v) if !v.opened && kind != "browser.close" => Some("ブラウザーは、まだ開いていません。"),
            Some(_) => None,
        };
        let mut refused = json!({ "type": "browser.refused", "view": m["view"], "message": kind });
        if let Some(rid) = m.get("requestId") {
            refused["requestId"] = rid.clone();
        }
        if let Some(e) = wrong {
            if !quiet {
                refused["error"] = e.into();
                self.send(screen, &refused);
            }
            return;
        }
        let session = self.views[&view].session_id.clone();
        let to = if kind == "browser.control" {
            format!("[{}]", text(&m, "to"))
        } else {
            String::new()
        };
        if !self.tell(m) {
            refused["error"] = "ブラウザーへの指定が正しくありません。".into();
            return self.send(screen, &refused);
        }
        if kind == "browser.close" {
            self.views.remove(&view);
        }
        if matches!(
            kind,
            "browser.close" | "browser.control" | "browser.install" | "browser.data.clear"
        ) {
            self.audit_view(kind, &session, &to);
        }
    }

    /// What gasho-daemon tells of a view, to the screen that opened it. One of a view closed meanwhile is passed by.
    fn on_browser_event(&mut self, kind: &str, mut m: Value) {
        let view = text(&m, "view").to_string();
        let Some(v) = self.views.get_mut(&view) else { return };
        let screen = v.screen;
        let failed = m.get("error").is_some();
        match kind {
            "browser.opened" | "browser.closed" if !v.opened => {
                m["requestId"] = v.request_id.clone();
                m["machine"] = self.machine["id"].clone();
                m["type"] = "browser.opened".into();
                if kind == "browser.opened" && !failed {
                    v.opened = true;
                } else {
                    self.views.remove(&view);
                    m.as_object_mut().expect("an object").remove("view");
                    if m.get("reason").is_none() {
                        m["reason"] = "failed".into();
                    }
                }
            }
            "browser.opened" => return,
            "browser.closed" => {
                self.views.remove(&view);
            }
            _ if !v.opened => return,
            _ => {}
        }
        self.send(screen, &m);
    }
}

fn usage_field(agent: &str) -> &'static str {
    match agent {
        "codex" => "codex",
        "antigravity" => "antigravity",
        _ => "usage",
    }
}

/// When the work a session is at began, as the screens show how long it takes (SessionInfo.work): kept while it works
/// on, and gone once it does not.
fn set_work(s: &mut Value, before: Option<Value>, now: i64) {
    let Some(o) = s.as_object_mut() else { return };
    if !matches!(o.get("status").and_then(Value::as_str), Some("busy" | "waiting")) {
        o.remove("work");
        return;
    }
    let work = before.unwrap_or_else(|| {
        let mut work = json!({ "startedAt": now });
        let output = o.get("tokens").and_then(|t| t["output"].as_i64());
        let codex = o.get("agent").is_some_and(|a| a == "codex");
        if let Some(n) = output.or(codex.then_some(0)) {
            work["outputTokens"] = n.into();
        }
        work
    });
    o.insert("work".into(), work);
}

/// A question to open a site in the session's browser says so in Gasho's words: nothing in it is the page's.
fn name_site(r: &mut Value) {
    let Some(site) = r["browser"]["site"].as_str() else {
        return;
    };
    let what = format!("{site} をブラウザーで開いて操作する");
    *r = json!({
        "id": r["id"], "toolName": "Gasho のブラウザーの道具", "input": "", "summary": what, "at": r["at"],
        "always": format!("このセッションのあいだ、{what}"), "browser": { "site": site },
    });
}

/// An id no heading has, in the Gasho server's form (h-<time>-<random>).
fn new_heading_id(list: &[WorktreeHeading]) -> String {
    loop {
        let id = format!("h-{:x}-{}", now_ms(), crate::managed::random_hex(3));
        if !list.iter().any(|h| h.id == id) {
            return id;
        }
    }
}

/// The ids of the sidebar's items as a screen gave them, each once. Only a plugin's item is hidden.
fn sidebar_ids(v: &Value, hidden: bool) -> Result<Vec<String>, String> {
    let Some(list) = v.as_array() else {
        return Err("サイドバーの項目の指定が正しくありません。".into());
    };
    if list.len() > MAX_SIDEBAR_ITEMS {
        return Err(format!("サイドバーの項目は{MAX_SIDEBAR_ITEMS}個までです。"));
    }
    let mut ids: Vec<String> = Vec::new();
    for id in list {
        let Some(id) = id.as_str().filter(|s| !s.is_empty() && js_len(s) <= MAX_SIDEBAR_ID) else {
            return Err("サイドバーの項目の指定が正しくありません。".into());
        };
        if hidden && !id.starts_with("plugin:") {
            return Err("隠せるのは、プラグインが足した項目だけです。".into());
        }
        if !ids.iter().any(|x| x == id) {
            ids.push(id.into());
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests;
