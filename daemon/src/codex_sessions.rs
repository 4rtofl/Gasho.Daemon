// The sessions of Codex that Gasho started (codex-sessions.ts). Each is a thread of Codex's own app-server, which runs
// apart from gasho-daemon: gasho-daemon connects to it, keeps the ids of its threads in codex-threads.json (in the
// same form as the TypeScript version), and loads them again each time it connects, so a turn goes on while
// gasho-daemon restarts. Claude Code's sessions do not come through here.
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{Shared, join_all};
use gasho_protocol::{
    AgentDefault, AgentModel, CommandResult, GitHubRepo, HookEvent, Int, PermissionDecision, QuestionAnswer,
    SessionInfo, SessionRepo, SessionStatus, SessionWorktree, TranscriptBlock, TranscriptEntry, TranscriptEntryRole,
};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use tokio::task::AbortHandle;

use crate::codex_map::{
    CodexRequest, entries_of_item, entries_of_turn_end, error_message, event_summary, last_agent_text, models_of,
    reply_of, request_of, session_status_of, stringify_pretty, text_input, text_of, transcript_of,
};
use crate::codex_rpc::{CodexRpc, Handler, Incoming, RpcError};
use crate::launch::{error, result};
use crate::log;
use crate::terminal::BoxFuture;
use crate::util::now_ms;

/// Reconnecting: the first wait, and the longest (ms).
const RETRY_MIN: u64 = 1000;
const RETRY_MAX: u64 = 30_000;
const TURNS_PAGE: i64 = 100;
const ITEMS_PAGE: i64 = 200;
/// JSON-RPC's "method not found", for a request of the app-server that Gasho cannot answer.
const NOT_SUPPORTED: i64 = -32601;
const NO_SESSION: &str = "このセッションは見つかりません。";
/// model/list: the most pages read.
const MODEL_PAGES: usize = 10;

/// What is known of a folder: its repository, the repositories inside it, its worktree and branch.
#[derive(Clone, Debug, Default)]
pub struct Folder {
    pub github: Option<GitHubRepo>,
    pub repos: Option<Vec<SessionRepo>>,
    pub worktree: Option<SessionWorktree>,
    pub git_branch: Option<String>,
}

/// A thread just started, and why it does not start with a default of agent.defaults it was given.
pub struct ThreadStarted {
    pub thread_id: String,
    pub warning: Option<String>,
}

pub struct CodexOptions {
    /// Where the threads are kept.
    pub file: PathBuf,
    /// gasho-daemon's version, told to the app-server.
    pub version: String,
    /// Starts the app-server if it does not run; gives its socket.
    pub start_server: Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>,
    pub describe: Arc<dyn Fn(String) -> BoxFuture<'static, Option<Folder>> + Send + Sync>,
    pub changed: Arc<dyn Fn() + Send + Sync>,
    pub event: Arc<dyn Fn(HookEvent) + Send + Sync>,
    pub append: Arc<dyn Fn(String, Vec<TranscriptEntry>) + Send + Sync>,
    /// The models Codex offers changed (see models).
    pub models_changed: Arc<dyn Fn() + Send + Sync>,
}

type Opening = Shared<BoxFuture<'static, Result<Arc<CodexRpc>, String>>>;
type Loading = Shared<BoxFuture<'static, Result<(), String>>>;

/// A conversation read, and the ids of its entries.
struct Known {
    entries: Vec<TranscriptEntry>,
    ids: HashSet<String>,
}

impl Known {
    fn new(entries: Vec<TranscriptEntry>) -> Known {
        let ids = entries.iter().map(|e| e.uuid.clone()).collect();
        Known { entries, ids }
    }
}

/// An input waiting to be sent, with the model and the effort level its turn switches the thread to.
#[derive(Clone)]
struct Queued {
    text: String,
    model: Option<String>,
    effort: Option<String>,
}

struct Thread {
    /// Tells this thread from one added later under the same id.
    serial: u64,
    info: SessionInfo,
    launched_at: i64,
    /// Inputs waiting for the thread to become idle, the next one first.
    queue: VecDeque<Queued>,
    sending: bool,
    /// The turn going on, and the last one that ended (its turn/start may be answered after it ended).
    turn_id: Option<String>,
    last_turn_ended: Option<String>,
    /// The input that started the turn going on.
    sent_text: Option<String>,
    said: Option<String>,
    pending: IndexMap<String, CodexRequest>,
    /// The requests already notified: the app-server sends those still open again after a reconnection.
    notified: HashSet<String>,
    /// Commands and file changes under way.
    items: HashMap<String, Value>,
    /// It was working when the connection ended.
    was_active: bool,
    /// Loading it failed: when it is tried again, and how long the next wait is.
    resume_timer: Option<AbortHandle>,
    resume_retry_ms: u64,
    transcript: Option<Known>,
    loading: Option<Loading>,
    /// What came in while the conversation was read.
    buffered: Vec<TranscriptEntry>,
}

impl Thread {
    fn set_name(&mut self, name: Option<String>) {
        self.info.title = name.clone();
        self.info.name = name;
    }

    fn stop_resume_retry(&mut self) {
        if let Some(h) = self.resume_timer.take() {
            h.abort();
        }
    }

    fn active(&self) -> bool {
        matches!(self.info.status, SessionStatus::Busy | SessionStatus::Waiting)
    }

    /// Adds entries to the conversation read; returns those new to it, for the browsers.
    fn add_entries(&mut self, entries: Vec<TranscriptEntry>) -> Vec<TranscriptEntry> {
        if entries.is_empty() {
            return entries;
        }
        if self.loading.is_some() {
            self.buffered.extend(entries.iter().cloned());
        }
        let added: Vec<TranscriptEntry> = match &self.transcript {
            Some(k) => entries.into_iter().filter(|e| !k.ids.contains(&e.uuid)).collect(),
            None => entries,
        };
        if let Some(k) = &mut self.transcript {
            for e in &added {
                k.ids.insert(e.uuid.clone());
                k.entries.push(e.clone());
            }
        }
        added
    }

    /// What thread/start and thread/resume say of the thread (`r`: their answer).
    fn apply_thread(&mut self, thread: &Value, r: &Value) {
        if let Some(cwd) = thread.get("cwd").and_then(Value::as_str) {
            self.info.cwd = cwd.into();
        }
        if let Some(name) = thread.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
            self.set_name(Some(name.into()));
        }
        if let Some(at) = thread.get("createdAt").and_then(Value::as_f64) {
            self.info.started_at = Int::from_f64(at * 1000.0);
        }
        if let Some(at) = thread
            .get("updatedAt")
            .and_then(Value::as_f64)
            .and_then(|a| Int::from_f64(a * 1000.0))
        {
            let last = self.info.last_activity_at.map_or(0, |l| l.0);
            self.info.last_activity_at = Some(Int(last.max(at.0)));
        }
        if let Some(m) = str_at(r, "model").filter(|m| !m.is_empty()) {
            self.info.model = Some(m.into());
        }
        if let Some(e) = str_at(r, "reasoningEffort").filter(|e| !e.is_empty()) {
            self.info.agent_effort = Some(e.into());
        }
        self.info.status = session_status_of(thread.get("status"));
    }
}

#[derive(Default)]
struct Inner {
    threads: IndexMap<String, Thread>,
    rpc: Option<Arc<CodexRpc>>,
    opening: Option<Opening>,
    retry_timer: Option<AbortHandle>,
    retry_ms: u64,
    serial: u64,
    /// The models Codex offers (model/list), once read; none when it offers none.
    models: Option<Vec<AgentModel>>,
}

impl Inner {
    fn thread(&mut self, id: &str, serial: u64) -> Option<&mut Thread> {
        self.threads.get_mut(id).filter(|t| t.serial == serial)
    }

    fn rpc_is(&self, rpc: &Arc<CodexRpc>) -> bool {
        self.rpc.as_ref().is_some_and(|r| Arc::ptr_eq(r, rpc))
    }
}

/// What a turn's end or an item gave: entries for the browsers, and events for the Gasho server.
#[derive(Default)]
struct Said {
    appended: Vec<TranscriptEntry>,
    events: Vec<(&'static str, Option<String>)>,
}

pub struct CodexSessions {
    o: CodexOptions,
    inner: Mutex<Inner>,
    /// One write of the file at a time.
    saving: tokio::sync::Mutex<()>,
}

fn session_info(thread_id: &str, cwd: &str, at: i64) -> SessionInfo {
    serde_json::from_value(json!({
        "sessionId": thread_id, "agent": "codex", "cwd": cwd, "status": "unknown", "rcMode": "none", "prLinks": [],
        "managed": true, "startedAt": at, "lastActivityAt": at,
    }))
    .expect("a session of Codex")
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn is_rpc_failure(e: &RpcError, text: &str) -> bool {
    matches!(e, RpcError::Failed { message, .. } if message.contains(text))
}

impl CodexSessions {
    pub fn new(o: CodexOptions) -> Arc<CodexSessions> {
        Arc::new(CodexSessions {
            o,
            inner: Mutex::new(Inner {
                retry_ms: RETRY_MIN,
                ..Inner::default()
            }),
            saving: tokio::sync::Mutex::new(()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }

    /// The inputs still to be typed into the threads (waitingInputs): an update waits for them.
    pub fn waiting_inputs(&self) -> usize {
        self.lock().threads.values().map(|t| t.queue.len()).sum()
    }

    /// An input waiting to be typed into the thread `id` (made in `cwd` when there is none), as `input` leaves it
    /// while the thread is busy.
    #[cfg(test)]
    pub(crate) fn wait_for_tests(&self, id: &str, cwd: &str, text: &str) {
        let mut inner = self.lock();
        if !inner.threads.contains_key(id) {
            add(&mut inner, id, cwd, None, None);
        }
        if let Some(t) = inner.threads.get_mut(id) {
            t.queue.push_back(Queued {
                text: text.into(),
                model: None,
                effort: None,
            });
        }
    }

    fn changed(&self) {
        (self.o.changed)();
    }

    /// Reads the threads kept, and connects to go on with them.
    pub async fn load(self: &Arc<Self>) {
        let file = &self.o.file;
        let text = match tokio::fs::read_to_string(file).await {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept {e}",
                    file.display()
                );
                return;
            }
        };
        let list = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Array(list)) => list,
            Ok(_) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept (not a list)",
                    file.display()
                );
                return;
            }
            Err(e) => {
                log!(
                    "cannot read {}; starting without the Codex sessions it kept {e}",
                    file.display()
                );
                return;
            }
        };
        let any = {
            let mut inner = self.lock();
            for s in &list {
                if let (Some(id), Some(cwd)) = (str_at(s, "threadId"), str_at(s, "cwd")) {
                    let at = s.get("launchedAt").and_then(Int::from_json).map(|i| i.0);
                    add(&mut inner, id, cwd, str_at(s, "name").map(String::from), at);
                }
            }
            !inner.threads.is_empty()
        };
        if any {
            self.connect_in_background();
        }
    }

    pub fn has(&self, session_id: &str) -> bool {
        self.lock().threads.contains_key(session_id)
    }

    /// The folder of a session of Codex.
    pub fn cwd_of(&self, session_id: &str) -> Option<String> {
        self.lock().threads.get(session_id).map(|t| t.info.cwd.clone())
    }

    pub fn sessions(&self) -> Vec<SessionInfo> {
        self.lock()
            .threads
            .values()
            .map(|t| {
                let mut info = t.info.clone();
                info.pending_inputs = (!t.queue.is_empty()).then_some(Int(t.queue.len() as i64));
                info.permission_requests =
                    (!t.pending.is_empty()).then(|| t.pending.values().map(|r| r.info.clone()).collect());
                info
            })
            .collect()
    }

    /// Starts a thread in `cwd`: at `effort` if given (refused when the thread's model does not offer it), and with the
    /// defaults of agent.defaults that Codex offers there. The others are left out, and the warning says why.
    pub async fn launch(
        self: &Arc<Self>,
        cwd: &str,
        name: Option<&str>,
        effort: Option<&str>,
        defaults: Option<&AgentDefault>,
    ) -> Result<ThreadStarted, String> {
        let rpc = self.ensure().await?;
        let mut model = defaults.and_then(|d| d.model.as_deref());
        // An effort level asked for goes before the default one.
        let mut default_effort = defaults.and_then(|d| d.effort.as_deref()).filter(|_| effort.is_none());
        let mut warning = None;
        if effort.is_some() || model.is_some() || default_effort.is_some() {
            // Codex takes any word and fails the turn on one its model does not have: what it offers is read first.
            match read_offer(&rpc, cwd).await {
                Ok(offer) => {
                    (model, default_effort, warning) = offer.usable(model, default_effort);
                    if let Some(problem) = effort.and_then(|e| offer.effort_problem(model, e)) {
                        return Err(problem);
                    }
                }
                Err(e) if effort.is_some() => return Err(e),
                // The defaults go as they are, rather than a launch failing on them.
                Err(e) => log!("could not check the defaults of Codex {e}"),
            }
        }
        // Only the folder (and the model and effort level): approvals and the sandbox are as the person set them up for
        // Codex (~/.codex/config.toml).
        let mut params = json!({ "cwd": cwd });
        if let Some(m) = model {
            params["model"] = json!(m);
        }
        if let Some(e) = effort.or(default_effort) {
            params["config"] = json!({ "model_reasoning_effort": e });
        }
        let r = rpc.request("thread/start", params).await.map_err(|e| e.to_string())?;
        let thread = r.get("thread").cloned().unwrap_or(Value::Null);
        let Some(thread_id) = str_at(&thread, "id").map(String::from) else {
            return Err("Codex が thread/start に正しく答えませんでした。".into());
        };
        let serial = {
            let mut inner = self.lock();
            let serial = add(&mut inner, &thread_id, cwd, name.map(String::from), Some(now_ms()));
            if let Some(t) = inner.thread(&thread_id, serial) {
                t.apply_thread(&thread, &r);
            }
            serial
        };
        if let Some(name) = name.filter(|n| !n.is_empty())
            && let Err(e) = rpc
                .request("thread/name/set", json!({ "threadId": thread_id, "name": name }))
                .await
        {
            log!("could not name the thread {thread_id} {e}");
        }
        self.describe(&thread_id, serial).await;
        self.save().await;
        self.changed();
        Ok(ThreadStarted { thread_id, warning })
    }

    /// An input, which switches the thread to `model` and `effort` (one of Codex's models, and one of its effort
    /// levels) for its turn and the next ones.
    pub async fn input(
        self: &Arc<Self>,
        session_id: &str,
        text: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> CommandResult {
        let (serial, first) = {
            let mut inner = self.lock();
            let Inner { threads, models, .. } = &mut *inner;
            let Some(t) = threads.get_mut(session_id) else {
                return error(NO_SESSION);
            };
            if let Some(e) = switch_problem(models.as_deref(), t, model, effort) {
                return error(e);
            }
            t.queue.push_back(Queued {
                text: text.into(),
                model: model.map(String::from),
                effort: effort.map(String::from),
            });
            (t.serial, t.queue.len() == 1)
        };
        if first {
            if let Some(e) = self.flush(session_id.into(), serial).await {
                return error(e);
            }
        } else {
            self.flush_in_background(session_id.into(), serial);
        }
        self.changed();
        let queued = self
            .lock()
            .thread(session_id, serial)
            .is_some_and(|t| !t.queue.is_empty());
        CommandResult {
            queued: Some(queued),
            ..result(true)
        }
    }

    /// The models Codex offers to switch to, once read.
    pub fn models(&self) -> Option<Vec<AgentModel>> {
        self.lock().models.clone()
    }

    pub async fn interrupt(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let (serial, rpc, turn) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            (t.serial, inner.rpc.clone(), t.turn_id.clone())
        };
        let Some(rpc) = rpc else {
            return error("Codex とつながっていません。");
        };
        let turn = match turn {
            Some(t) => Some(t),
            None => match active_turn(&rpc, session_id).await {
                Ok(turn) => {
                    if let Some(t) = self.lock().thread(session_id, serial) {
                        t.turn_id.clone_from(&turn);
                    }
                    turn
                }
                Err(e) => {
                    log!("session.interrupt failed {e}");
                    return error(e.to_string());
                }
            },
        };
        let Some(turn) = turn else {
            return error("作業中ではありません。");
        };
        if let Err(e) = rpc
            .request("turn/interrupt", json!({ "threadId": session_id, "turnId": turn }))
            .await
        {
            log!("session.interrupt failed {e}");
            return error(e.to_string());
        }
        result(true)
    }

    pub async fn rename(self: &Arc<Self>, session_id: &str, name: &str) -> CommandResult {
        let Some(serial) = self.lock().threads.get(session_id).map(|t| t.serial) else {
            return error(NO_SESSION);
        };
        let done = async {
            let rpc = self.ensure().await?;
            rpc.request("thread/name/set", json!({ "threadId": session_id, "name": name }))
                .await
                .map_err(|e| e.to_string())
        };
        if let Err(e) = done.await {
            log!("session.rename failed {e}");
            return error(e);
        }
        if let Some(t) = self.lock().thread(session_id, serial) {
            t.set_name(Some(name.into()));
        }
        self.save().await;
        self.changed();
        result(true)
    }

    /// Takes a session away from Gasho. Its conversation stays with Codex (`codex resume` opens it).
    pub async fn remove(self: &Arc<Self>, session_id: &str) -> CommandResult {
        let (serial, rpc, turn, active) = {
            let inner = self.lock();
            let Some(t) = inner.threads.get(session_id) else {
                return error(NO_SESSION);
            };
            (t.serial, inner.rpc.clone(), t.turn_id.clone(), t.active())
        };
        if let Some(rpc) = rpc {
            let turn = match turn {
                Some(t) => Some(t),
                None if active => active_turn(&rpc, session_id).await.ok().flatten(),
                None => None,
            };
            if let Some(turn) = turn
                && let Err(e) = rpc
                    .request("turn/interrupt", json!({ "threadId": session_id, "turnId": turn }))
                    .await
            {
                log!("could not stop the turn of {session_id} {e}");
            }
            if let Err(e) = rpc
                .request("thread/unsubscribe", json!({ "threadId": session_id }))
                .await
            {
                log!("could not leave the thread {session_id} {e}");
            }
        }
        self.forget(session_id, serial, "removed").await;
        result(true)
    }

    /// Answers a request of the session; returns why it cannot be answered.
    pub fn answer(
        &self,
        session_id: &str,
        permission_id: &str,
        decision: PermissionDecision,
        answers: Option<&[QuestionAnswer]>,
    ) -> Option<String> {
        {
            let mut inner = self.lock();
            let rpc = inner.rpc.clone();
            let Some(t) = inner.threads.get_mut(session_id) else {
                return Some("この確認は、すでに答えが出ています。".into());
            };
            let Some(r) = t.pending.get(permission_id) else {
                return Some("この確認は、すでに答えが出ています。".into());
            };
            let Some(rpc) = rpc else {
                return Some("Codex とつながっていません。つながり直してから、もう一度答えてください。".into());
            };
            match reply_of(r, decision, answers) {
                Ok(reply) => rpc.respond(&r.id, reply),
                Err(e) => return Some(e),
            }
            t.pending.shift_remove(permission_id);
        }
        self.changed();
        None
    }

    /// A page of a session's conversation: its entries, where it starts, how many there are, and why it could not be
    /// read.
    pub async fn page(
        self: &Arc<Self>,
        session_id: &str,
        before: Option<i64>,
        limit: i64,
    ) -> (Vec<TranscriptEntry>, i64, i64, Option<String>) {
        let Some(serial) = self.lock().threads.get(session_id).map(|t| t.serial) else {
            return (Vec::new(), 0, 0, Some("session not found".into()));
        };
        let read = async {
            self.ensure().await?;
            self.read_once(session_id, serial).await
        };
        if let Err(e) = read.await {
            return (Vec::new(), 0, 0, Some(e));
        }
        let mut inner = self.lock();
        let entries = inner
            .thread(session_id, serial)
            .and_then(|t| t.transcript.as_ref())
            .map_or(&[][..], |k| &k.entries[..]);
        let total = entries.len() as i64;
        let end = before.unwrap_or(total).clamp(0, total);
        let start = (end - limit).max(0);
        let page = entries
            .get(start as usize..end as usize)
            .map(<[TranscriptEntry]>::to_vec)
            .unwrap_or_default();
        (page, start, total, None)
    }

    /// Reads again what is known of the sessions' folders.
    pub async fn refresh_details(self: &Arc<Self>) {
        let threads: Vec<(String, u64)> = self
            .lock()
            .threads
            .values()
            .map(|t| (t.info.session_id.clone(), t.serial))
            .collect();
        let mut changed = false;
        for (id, serial) in threads {
            changed |= self.describe(&id, serial).await;
        }
        if changed {
            self.changed();
        }
    }

    // ---- the connection ----

    async fn ensure(self: &Arc<Self>) -> Result<Arc<CodexRpc>, String> {
        let opening = {
            let mut inner = self.lock();
            if let Some(rpc) = inner.rpc.as_ref().filter(|r| r.open()) {
                return Ok(rpc.clone());
            }
            match &inner.opening {
                Some(o) => o.clone(),
                None => {
                    let me = self.clone();
                    let o: Opening = async move {
                        let r = me.open().await;
                        me.lock().opening = None;
                        r
                    }
                    .boxed()
                    .shared();
                    inner.opening = Some(o.clone());
                    o
                }
            }
        };
        opening.await
    }

    fn open(self: &Arc<Self>) -> BoxFuture<'static, Result<Arc<CodexRpc>, String>> {
        let me = self.clone();
        Box::pin(async move {
            let socket = (me.o.start_server)().await?;
            // Until it is connected there are no threads loaded in it for it to say anything about.
            let connected = Arc::new(AtomicBool::new(false));
            let handler: Handler = {
                let weak = Arc::downgrade(&me);
                let connected = connected.clone();
                Arc::new(move |rpc: &Arc<CodexRpc>, incoming| {
                    let Some(me) = weak.upgrade() else { return };
                    match incoming {
                        Incoming::Notification { method, params } => me.on_notification(&method, &params),
                        Incoming::Request { id, method, params } => {
                            if connected.load(Ordering::SeqCst) {
                                me.on_request(rpc, &id, &method, &params);
                            }
                        }
                        Incoming::Closed => {
                            if connected.load(Ordering::SeqCst) {
                                me.on_closed(rpc);
                            }
                        }
                    }
                })
            };
            let rpc = CodexRpc::connect(&socket, &me.o.version, handler)
                .await
                .map_err(|e| e.to_string())?;
            connected.store(true, Ordering::SeqCst);
            if !rpc.open() {
                return Err("Codex との接続が切れました。".into());
            }
            let threads: Vec<(String, u64)> = {
                let mut inner = me.lock();
                inner.rpc = Some(rpc.clone());
                inner.retry_ms = RETRY_MIN;
                inner
                    .threads
                    .values()
                    .map(|t| (t.info.session_id.clone(), t.serial))
                    .collect()
            };
            join_all(
                threads
                    .into_iter()
                    .map(|(id, serial)| me.resume(rpc.clone(), id, serial)),
            )
            .await;
            // A retry that came while the threads were loading found this connection still opening, and left it at that.
            if !rpc.open() {
                me.retry_later();
            }
            me.changed();
            {
                let (me, rpc) = (me.clone(), rpc.clone());
                tokio::spawn(async move { me.read_models(&rpc).await });
            }
            Ok(rpc)
        })
    }

    /// Reads the models Codex offers (model/list, as its own picker lists them), and tells when they changed. A
    /// Codex without model/list offers none.
    async fn read_models(&self, rpc: &CodexRpc) {
        let mut models = Vec::new();
        let mut cursor = None;
        for _ in 0..MODEL_PAGES {
            let r = match rpc.request("model/list", json!({ "cursor": cursor })).await {
                Ok(r) => r,
                Err(e) => {
                    log!("could not read the models of Codex {e}");
                    return;
                }
            };
            models.extend(models_of(&r));
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        let models = (!models.is_empty()).then_some(models);
        let changed = {
            let mut inner = self.lock();
            let changed = inner.models != models;
            inner.models = models;
            changed
        };
        if changed {
            (self.o.models_changed)();
        }
    }

    fn connect_in_background(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.ensure().await {
                log!("cannot connect to Codex's app-server {e}");
                me.retry_later();
            }
        });
    }

    fn retry_later(self: &Arc<Self>) {
        let mut inner = self.lock();
        if inner.retry_timer.is_some() || inner.threads.is_empty() {
            return;
        }
        let ms = inner.retry_ms;
        inner.retry_ms = (ms * 2).min(RETRY_MAX);
        let me = self.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            me.lock().retry_timer = None;
            me.connect_in_background();
        });
        inner.retry_timer = Some(timer.abort_handle());
    }

    fn on_closed(self: &Arc<Self>, rpc: &Arc<CodexRpc>) {
        {
            let mut inner = self.lock();
            if !inner.rpc_is(rpc) {
                return;
            }
            inner.rpc = None;
            for t in inner.threads.values_mut() {
                t.was_active = t.active();
                t.info.status = SessionStatus::Unknown;
                t.pending.clear();
                t.turn_id = None;
                t.stop_resume_retry();
            }
        }
        log!("the connection to Codex's app-server ended");
        self.changed();
        self.retry_later();
    }

    /// Loads a thread into this connection, and catches up with what happened while it was away.
    fn resume(self: &Arc<Self>, rpc: Arc<CodexRpc>, id: String, serial: u64) -> BoxFuture<'static, ()> {
        let me = self.clone();
        Box::pin(async move {
            if let Some(t) = me.lock().thread(&id, serial) {
                t.stop_resume_retry();
            }
            match me.try_resume(&rpc, &id, serial).await {
                Ok(()) => {}
                Err(e) if is_rpc_failure(&e, "no rollout found") => {
                    log!("Codex no longer has the thread {id}");
                    me.forget(&id, serial, "gone").await;
                }
                Err(e) => {
                    log!("could not load the thread {id} {e}");
                    me.retry_resume(rpc, id, serial);
                }
            }
        })
    }

    async fn try_resume(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        let r = rpc
            .request("thread/resume", json!({ "threadId": id, "excludeTurns": true }))
            .await?;
        let thread = r.get("thread").cloned().unwrap_or(Value::Null);
        let active = self.lock().thread(id, serial).is_some_and(|t| {
            t.apply_thread(&thread, &r);
            t.active()
        });
        if active {
            let turn = active_turn(rpc, id).await?;
            if let Some(t) = self.lock().thread(id, serial) {
                t.turn_id = turn;
            }
        }
        self.describe(id, serial).await;
        let read = self.lock().thread(id, serial).is_some_and(|t| t.transcript.is_some());
        if read {
            self.catch_up(rpc, id, serial).await?;
        }
        let stopped = self.lock().thread(id, serial).and_then(|t| {
            let stopped = t.was_active && t.info.status == SessionStatus::Idle;
            t.was_active = false;
            t.resume_retry_ms = RETRY_MIN;
            stopped.then(|| event_summary(t.said.as_deref()))
        });
        if let Some(summary) = stopped {
            self.event(id, serial, "Stop", summary, None);
        }
        self.flush_in_background(id.into(), serial);
        Ok(())
    }

    /// Loads a thread again after a while: the others on the connection work, so the connection stays.
    fn retry_resume(self: &Arc<Self>, rpc: Arc<CodexRpc>, id: String, serial: u64) {
        let ms = {
            let mut inner = self.lock();
            if !inner.rpc_is(&rpc) {
                return;
            }
            let Some(t) = inner.thread(&id, serial) else { return };
            t.info.status = SessionStatus::Unknown;
            t.turn_id = None;
            t.resume_retry_ms
        };
        self.changed();
        let me = self.clone();
        let (rid, rrpc) = (id.clone(), rpc.clone());
        let timer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let again = {
                let mut inner = me.lock();
                let same = inner.rpc_is(&rrpc);
                inner.thread(&rid, serial).map(|t| t.resume_timer = None).is_some() && same
            };
            if again {
                me.resume(rrpc, rid, serial).await;
            }
        });
        let mut inner = self.lock();
        match inner.thread(&id, serial) {
            Some(t) => {
                t.resume_timer = Some(timer.abort_handle());
                t.resume_retry_ms = (t.resume_retry_ms * 2).min(RETRY_MAX);
            }
            None => timer.abort(),
        }
    }

    // ---- what the app-server says ----

    fn on_notification(self: &Arc<Self>, method: &str, params: &Map<String, Value>) {
        let Some(id) = params.get("threadId").and_then(Value::as_str) else {
            return;
        };
        let mut said = Said::default();
        let (mut flush, mut save, mut resume) = (false, false, None);
        let serial = {
            let mut inner = self.lock();
            let rpc = inner.rpc.clone();
            let Some(t) = inner.threads.get_mut(id) else { return };
            match method {
                "thread/status/changed" => {
                    t.info.status = session_status_of(params.get("status"));
                    flush = true;
                }
                "thread/name/updated" => {
                    t.set_name(params.get("threadName").and_then(Value::as_str).map(String::from));
                    save = true;
                }
                "thread/closed" => match rpc {
                    Some(rpc) => resume = Some(rpc),
                    None => return,
                },
                "turn/started" => {
                    t.turn_id = params
                        .get("turn")
                        .and_then(|turn| turn.get("id"))
                        .and_then(Value::as_str)
                        .map(String::from);
                    t.said = None;
                    t.info.last_activity_at = Some(Int(now_ms()));
                    let summary = event_summary(t.sent_text.take().as_deref());
                    said.events.push(("UserPromptSubmit", summary));
                }
                "turn/completed" => said = on_turn_end(t, params.get("turn").unwrap_or(&Value::Null)),
                "item/started" => {
                    let item = params.get("item").cloned().unwrap_or(Value::Null);
                    if matches!(str_at(&item, "type"), Some("commandExecution" | "fileChange")) {
                        t.items.insert(text_of(item.get("id")), item.clone());
                    }
                    said.appended = t.add_entries(entries_of_item(&item, true));
                }
                "item/completed" => {
                    let item = params.get("item").cloned().unwrap_or(Value::Null);
                    t.items.remove(&text_of(item.get("id")));
                    if str_at(&item, "type") == Some("agentMessage")
                        && let Some(text) = str_at(&item, "text").filter(|t| !t.is_empty())
                    {
                        t.said = Some(text.into());
                    }
                    t.info.last_activity_at = Some(Int(now_ms()));
                    said.appended = t.add_entries(entries_of_item(&item, false));
                }
                // Answered here, in a terminal, or by another client.
                "serverRequest/resolved" => {
                    let key = format!("codex-{}", text_of(params.get("requestId")));
                    if t.pending.shift_remove(&key).is_none() {
                        return;
                    }
                }
                _ => return,
            }
            t.serial
        };
        if let Some(rpc) = resume {
            tokio::spawn(self.resume(rpc, id.into(), serial));
            return;
        }
        self.tell(id, serial, said);
        if flush {
            self.flush_in_background(id.into(), serial);
        }
        if save {
            let me = self.clone();
            tokio::spawn(async move { me.save().await });
        }
        self.changed();
    }

    /// Sends what a thread said: its new entries, then its events.
    fn tell(&self, id: &str, serial: u64, said: Said) {
        if !said.appended.is_empty() {
            (self.o.append)(id.into(), said.appended);
        }
        for (event, summary) in said.events {
            self.event(id, serial, event, summary, None);
        }
    }

    fn on_request(self: &Arc<Self>, rpc: &Arc<CodexRpc>, id: &Value, method: &str, params: &Map<String, Value>) {
        let Some(thread_id) = params.get("threadId").and_then(Value::as_str) else {
            return;
        };
        let notify = {
            let mut inner = self.lock();
            // Another client's thread is that client's to answer.
            let Some(t) = inner.threads.get_mut(thread_id) else {
                return;
            };
            let item = params
                .get("itemId")
                .and_then(Value::as_str)
                .and_then(|i| t.items.get(i));
            match request_of(id, method, params, item, now_ms()) {
                Some(request) => {
                    let key = request.info.id.clone();
                    let notify = t
                        .notified
                        .insert(key.clone())
                        .then(|| (t.serial, request.info.tool_name.clone(), request.info.summary.clone()));
                    t.pending.insert(key, request);
                    Some(notify)
                }
                None => None,
            }
        };
        let Some(notify) = notify else {
            log!("Codex asked {method}, which Gasho cannot answer");
            rpc.respond_error(id, NOT_SUPPORTED, &format!("Gasho cannot answer {method}"));
            return;
        };
        if let Some((serial, tool, summary)) = notify {
            self.event(thread_id, serial, "Notification", summary, Some(tool));
        }
        self.changed();
    }

    // ---- sending ----

    /// Starts a turn with the next input, if the thread can take it; returns why it could not be sent.
    fn flush(self: &Arc<Self>, id: String, serial: u64) -> BoxFuture<'static, Option<String>> {
        let me = self.clone();
        Box::pin(async move {
            let (rpc, input) = {
                let mut inner = me.lock();
                let rpc = inner.rpc.clone();
                let t = inner.thread(&id, serial)?;
                let (Some(rpc), Some(input)) = (rpc, t.queue.front().cloned()) else {
                    return None;
                };
                if t.sending || t.info.status != SessionStatus::Idle {
                    return None;
                }
                t.sending = true;
                t.sent_text = Some(input.text.clone());
                (rpc, input)
            };
            let mut params = json!({ "threadId": id, "input": text_input(&input.text) });
            if let Some(m) = &input.model {
                params["model"] = json!(m);
            }
            if let Some(e) = &input.effort {
                params["effort"] = json!(e);
            }
            let r = rpc.request("turn/start", params).await;
            let mut refused = None;
            let again = {
                let mut inner = me.lock();
                let same = inner.rpc_is(&rpc);
                let t = inner.thread(&id, serial)?;
                let turn = r.as_ref().map(|v| {
                    v.get("turn")
                        .and_then(|t| t.get("id"))
                        .and_then(Value::as_str)
                        .map(String::from)
                });
                match turn {
                    Ok(Some(turn)) => {
                        t.queue.pop_front();
                        // Codex keeps them for the next turns, and says nothing of them until the thread is loaded again.
                        if let Some(m) = input.model {
                            t.info.model = Some(m);
                        }
                        if let Some(e) = input.effort {
                            t.info.agent_effort = Some(e);
                        }
                        if t.last_turn_ended.as_deref() != Some(turn.as_str()) {
                            t.turn_id = Some(turn);
                            if t.info.status == SessionStatus::Idle {
                                t.info.status = SessionStatus::Busy;
                            }
                        }
                    }
                    // Sent again once connected: the thread did not take it, or nothing says that it did.
                    Err(RpcError::Closed(_)) => t.sent_text = None,
                    Ok(None) => {
                        t.sent_text = None;
                        t.queue.pop_front();
                        refused = Some("Codex が turn/start に正しく答えませんでした。".to_string());
                    }
                    Err(e) => {
                        t.sent_text = None;
                        t.queue.pop_front();
                        refused = Some(e.to_string());
                    }
                }
                t.sending = false;
                // Nothing else would send the next one: the thread stayed idle (the input failed), or became idle
                // meanwhile.
                !t.queue.is_empty() && t.info.status == SessionStatus::Idle && same
            };
            if again {
                me.flush_in_background(id.clone(), serial);
            }
            refused.map(|e| {
                log!("Codex did not take the input for {id} {e}");
                format!("Codex が発言を受け付けませんでした：{e}")
            })
        })
    }

    fn flush_in_background(self: &Arc<Self>, id: String, serial: u64) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Some(e) = me.flush(id.clone(), serial).await {
                me.event(&id, serial, "StopFailure", event_summary(Some(&e)), None);
            }
            me.changed();
        });
    }

    // ---- the conversation ----

    async fn read_once(self: &Arc<Self>, id: &str, serial: u64) -> Result<(), String> {
        let loading = {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else {
                return Ok(());
            };
            if t.transcript.is_some() {
                return Ok(());
            }
            match &t.loading {
                Some(l) => l.clone(),
                None => {
                    let me = self.clone();
                    let id = id.to_string();
                    let l: Loading = async move {
                        let read = async {
                            let rpc = me.ensure().await?;
                            me.read(&rpc, &id).await.map_err(|e| e.to_string())
                        }
                        .await;
                        let mut inner = me.lock();
                        if let Some(t) = inner.thread(&id, serial) {
                            if let Ok(entries) = &read {
                                let mut known = Known::new(entries.clone());
                                for e in std::mem::take(&mut t.buffered) {
                                    if known.ids.insert(e.uuid.clone()) {
                                        known.entries.push(e);
                                    }
                                }
                                t.transcript = Some(known);
                            }
                            t.buffered.clear();
                            t.loading = None;
                        }
                        read.map(|_| ())
                    }
                    .boxed()
                    .shared();
                    t.loading = Some(l.clone());
                    l
                }
            }
        };
        loading.await
    }

    /// The whole conversation of a thread, page by page.
    async fn read(&self, rpc: &Arc<CodexRpc>, id: &str) -> Result<Vec<TranscriptEntry>, RpcError> {
        let mut turns: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({
                "threadId": id, "sortDirection": "asc", "limit": TURNS_PAGE, "itemsView": "notLoaded",
            });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let r = match rpc.request("thread/turns/list", params).await {
                Ok(r) => r,
                // A thread has no conversation to list until its first message.
                Err(e) if is_rpc_failure(&e, "not materialized") => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            turns.extend(r.get("data").and_then(Value::as_array).cloned().unwrap_or_default());
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        if turns.is_empty() {
            return Ok(Vec::new());
        }
        let mut items: Vec<(String, Value)> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = json!({ "threadId": id, "limit": ITEMS_PAGE });
            if let Some(c) = &cursor {
                params["cursor"] = json!(c);
            }
            let r = rpc.request("thread/items/list", params).await?;
            for d in r.get("data").and_then(Value::as_array).into_iter().flatten() {
                items.push((text_of(d.get("turnId")), d.get("item").cloned().unwrap_or(Value::Null)));
            }
            cursor = next_cursor(&r);
            if cursor.is_none() {
                break;
            }
        }
        Ok(transcript_of(&turns, &items))
    }

    /// After a reconnection: what the conversation gained while the connection was gone reaches the browsers.
    async fn catch_up(&self, rpc: &Arc<CodexRpc>, id: &str, serial: u64) -> Result<(), RpcError> {
        // On the connection being opened: asking for a connection here would wait for the opening, which waits for
        // this.
        let entries = self.read(rpc, id).await?;
        let added = {
            let mut inner = self.lock();
            if !inner.rpc_is(rpc) {
                return Ok(());
            }
            let Some(t) = inner.thread(id, serial) else {
                return Ok(());
            };
            let added: Vec<TranscriptEntry> = match &t.transcript {
                Some(k) => entries.iter().filter(|e| !k.ids.contains(&e.uuid)).cloned().collect(),
                None => entries.clone(),
            };
            let said = entries.iter().rev().find(|e| {
                e.role == TranscriptEntryRole::Assistant
                    && matches!(e.blocks.first(), Some(TranscriptBlock::Text { .. }))
            });
            if let Some(TranscriptBlock::Text { text }) = said.and_then(|e| e.blocks.first()) {
                t.said = Some(text.clone());
            }
            t.transcript = Some(Known::new(entries));
            added
        };
        if !added.is_empty() {
            (self.o.append)(id.into(), added);
        }
        Ok(())
    }

    // ---- the sessions ----

    /// Returns whether what is known of the folder changed.
    async fn describe(&self, id: &str, serial: u64) -> bool {
        let Some(cwd) = self.lock().thread(id, serial).map(|t| t.info.cwd.clone()) else {
            return false;
        };
        let Some(folder) = (self.o.describe)(cwd).await else {
            return false;
        };
        let mut inner = self.lock();
        let Some(t) = inner.thread(id, serial) else {
            return false;
        };
        let before = serde_json::to_string(&t.info).ok();
        t.info.github = folder.github;
        t.info.repos = folder.repos;
        t.info.worktree = folder.worktree;
        t.info.git_branch = folder.git_branch;
        serde_json::to_string(&t.info).ok() != before
    }

    async fn forget(&self, id: &str, serial: u64, reason: &str) {
        let cwd = {
            let mut inner = self.lock();
            let Some(t) = inner.thread(id, serial) else { return };
            t.stop_resume_retry();
            let cwd = t.info.cwd.clone();
            inner.threads.shift_remove(id);
            cwd
        };
        self.save().await;
        (self.o.event)(hook_event(id, &cwd, "SessionEnd", Some(reason.into()), None));
        self.changed();
    }

    fn event(&self, id: &str, serial: u64, event: &str, summary: Option<String>, tool: Option<String>) {
        let Some(cwd) = self.lock().thread(id, serial).map(|t| t.info.cwd.clone()) else {
            return;
        };
        (self.o.event)(hook_event(id, &cwd, event, summary, tool));
    }

    /// One write at a time, renamed over the file, so that an exit while writing leaves the last one.
    async fn save(&self) {
        let _one = self.saving.lock().await;
        let list: Vec<Value> = self
            .lock()
            .threads
            .values()
            .map(|t| {
                let mut o = Map::new();
                o.insert("threadId".into(), json!(t.info.session_id));
                o.insert("cwd".into(), json!(t.info.cwd));
                if let Some(name) = t.info.name.as_ref().filter(|n| !n.is_empty()) {
                    o.insert("name".into(), json!(name));
                }
                o.insert("launchedAt".into(), json!(t.launched_at));
                Value::Object(o)
            })
            .collect();
        let file = &self.o.file;
        let tmp = PathBuf::from(format!("{}.tmp", file.display()));
        let text = format!("{}\n", stringify_pretty(&Value::Array(list)));
        let written = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .await?;
            f.write_all(text.as_bytes()).await?;
            f.flush().await?;
            drop(f);
            tokio::fs::rename(&tmp, file).await
        };
        if let Err(e) = written.await {
            log!("could not save {} {e}", file.display());
        }
    }
}

/// The turn going on in a thread, if one is.
async fn active_turn(rpc: &CodexRpc, id: &str) -> Result<Option<String>, RpcError> {
    let r = rpc
        .request(
            "thread/turns/list",
            json!({ "threadId": id, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" }),
        )
        .await?;
    let turn = r.get("data").and_then(Value::as_array).and_then(|d| d.first());
    Ok(turn
        .filter(|t| str_at(t, "status") == Some("inProgress"))
        .and_then(|t| str_at(t, "id"))
        .map(String::from))
}

/// Why an input cannot switch the thread to `model` and `effort`. Codex takes any, and fails the turn on a model it
/// does not have, or an effort level its model does not.
fn switch_problem(
    models: Option<&[AgentModel]>,
    t: &Thread,
    model: Option<&str>,
    effort: Option<&str>,
) -> Option<&'static str> {
    if model.is_none() && effort.is_none() {
        return None;
    }
    let Some(models) = models else {
        return Some("Codex のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。");
    };
    let find = |id: &str| models.iter().find(|m| m.id == id);
    if model.is_some_and(|m| find(m).is_none()) {
        return Some("このモデルは、この working server の Codex にありません。");
    }
    let effort = effort?;
    // The model of the turn: the one asked for, the last one an input waiting asks for, or the thread's.
    let on = model
        .map(String::from)
        .or_else(|| t.queue.iter().rev().find_map(|q| q.model.clone()))
        .or_else(|| t.info.model.clone());
    let takes = on
        .as_deref()
        .and_then(find)
        .is_some_and(|m| m.efforts.iter().any(|e| e == effort));
    (!takes).then_some("この Effort は、このモデルでは選べません。")
}

/// What Codex offers a thread started in a folder: the model of its configuration there, and the models of model/list
/// (hidden ones too).
struct Offer {
    configured: Option<String>,
    models: Vec<Value>,
}

async fn read_offer(rpc: &CodexRpc, cwd: &str) -> Result<Offer, String> {
    let config = rpc
        .request("config/read", json!({ "cwd": cwd }))
        .await
        .map_err(|e| e.to_string())?;
    let configured = config
        .pointer("/config/model")
        .and_then(Value::as_str)
        .map(String::from);
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({ "includeHidden": true });
        if let Some(c) = &cursor {
            params["cursor"] = json!(c);
        }
        let r = rpc.request("model/list", params).await.map_err(|e| e.to_string())?;
        models.extend(r.get("data").and_then(Value::as_array).cloned().unwrap_or_default());
        cursor = next_cursor(&r);
        if cursor.is_none() {
            break;
        }
    }
    Ok(Offer { configured, models })
}

impl Offer {
    fn find(&self, id: &str) -> Option<&Value> {
        self.models
            .iter()
            .find(|m| str_at(m, "model") == Some(id) || str_at(m, "id") == Some(id))
    }

    /// The model a thread starts on with `model` (else the configuration's, else Codex's default), for people, and the
    /// effort levels it offers. For a model model/list does not have, any level a listed model offers will do.
    fn efforts(&self, model: Option<&str>) -> (String, Vec<String>) {
        let efforts_of = |m: &Value| -> Vec<String> {
            m.get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|o| str_at(o, "reasoningEffort").map(String::from))
                .collect()
        };
        let wanted = model.or(self.configured.as_deref());
        let chosen = match wanted {
            Some(id) => self.find(id),
            None => self
                .models
                .iter()
                .find(|m| m.get("isDefault") == Some(&Value::Bool(true))),
        };
        let offered = match chosen {
            Some(m) => efforts_of(m),
            None => self.models.iter().flat_map(efforts_of).fold(Vec::new(), |mut all, e| {
                if !all.contains(&e) {
                    all.push(e);
                }
                all
            }),
        };
        let shown = wanted
            .or_else(|| chosen.and_then(|m| str_at(m, "model")))
            .unwrap_or("既定のモデル");
        (shown.into(), offered)
    }

    /// Why a thread on `model` cannot start at `effort`, asked for.
    fn effort_problem(&self, model: Option<&str>, effort: &str) -> Option<String> {
        let (shown, offered) = self.efforts(model);
        if offered.iter().any(|o| o == effort) {
            return None;
        }
        Some(if offered.is_empty() {
            format!("Codex がモデルの一覧を返さなかったので、Effort「{effort}」を使えるか分かりません。")
        } else {
            format!(
                "Codex（{shown}）は Effort「{effort}」を受け付けません。受け付けるのは {} です。",
                offered.join("・")
            )
        })
    }

    /// The default model and effort level a thread can start with, and why the others are left out. Without a list of
    /// models, both go as they are.
    fn usable<'a>(
        &self,
        model: Option<&'a str>,
        effort: Option<&'a str>,
    ) -> (Option<&'a str>, Option<&'a str>, Option<String>) {
        if self.models.is_empty() {
            return (model, effort, None);
        }
        let mut why = Vec::new();
        let model = model.filter(|m| {
            let has = self.find(m).is_some();
            if !has {
                why.push(format!(
                    "既定のモデル「{m}」は、この working server の Codex にないため、使わずに起動しました。"
                ));
            }
            has
        });
        let effort = effort.filter(|e| {
            let (shown, offered) = self.efforts(model);
            let has = offered.iter().any(|o| o == e);
            if !has {
                why.push(format!(
                    "既定の Effort「{e}」は、Codex（{shown}）では選べないため、使わずに起動しました。"
                ));
            }
            has
        });
        (model, effort, (!why.is_empty()).then(|| why.concat()))
    }
}

fn next_cursor(r: &Value) -> Option<String> {
    r.get("nextCursor")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(String::from)
}

/// Adds a thread (in place of one with the same id); returns its serial.
fn add(inner: &mut Inner, id: &str, cwd: &str, name: Option<String>, launched_at: Option<i64>) -> u64 {
    let at = launched_at.unwrap_or_else(now_ms);
    inner.serial += 1;
    let mut t = Thread {
        serial: inner.serial,
        info: session_info(id, cwd, at),
        launched_at: at,
        queue: VecDeque::new(),
        sending: false,
        turn_id: None,
        last_turn_ended: None,
        sent_text: None,
        said: None,
        pending: IndexMap::new(),
        notified: HashSet::new(),
        items: HashMap::new(),
        was_active: false,
        resume_timer: None,
        resume_retry_ms: RETRY_MIN,
        transcript: None,
        loading: None,
        buffered: Vec::new(),
    };
    t.set_name(name);
    if let Some(old) = inner.threads.get_mut(id) {
        old.stop_resume_retry();
        *old = t;
    } else {
        inner.threads.insert(id.into(), t);
    }
    inner.serial
}

/// What a turn's end adds: the mark of an interrupted turn or the error of a failed one, and its Stop.
fn on_turn_end(t: &mut Thread, turn: &Value) -> Said {
    let id = str_at(turn, "id").map(String::from);
    if t.turn_id.is_some() && t.turn_id == id {
        t.turn_id = None;
    }
    t.last_turn_ended = id;
    t.items.clear();
    t.notified.clear();
    t.info.last_activity_at = Some(Int(now_ms()));
    let appended = t.add_entries(entries_of_turn_end(turn));
    let mut events = Vec::new();
    match str_at(turn, "status") {
        Some("completed") => {
            let said = t.said.clone().or_else(|| last_agent_text(turn.get("items")));
            events.push(("Stop", event_summary(said.as_deref())));
        }
        Some("failed") => events.push(("StopFailure", event_summary(error_message(turn)))),
        _ => {}
    }
    Said { appended, events }
}

fn hook_event(id: &str, cwd: &str, event: &str, summary: Option<String>, tool: Option<String>) -> HookEvent {
    HookEvent {
        at: Int(now_ms()),
        automatic: None,
        cwd: Some(cwd.into()),
        event: event.into(),
        notification: None,
        notification_type: tool.is_some().then(|| "permission_prompt".to_string()),
        session_id: id.into(),
        summary,
        tool_name: tool,
    }
}

#[cfg(test)]
mod tests;
