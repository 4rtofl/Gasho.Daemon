// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// IntegratedBrowser (4rtofl/Gasho.Epic#1554): each session may have a Chromium without a window, whose pages an app
// shows in a panel and operates. Gasho.Hub's docs/browser.md says how the messages go; ../../docs/browser.md says how
// this side is made.
//
// Browsers hands the messages of each view to the browser of its session (run.rs), a task of its own that holds the
// Chromium (process.rs, spoken to with cdp.rs), the tabs (tab.rs) and the views (view.rs). The browser is started when
// a view opens or the session's agent uses a tool (agent.rs), and let go after a while without either. Its cookies are
// in a folder of the session's (browser/profiles/), which goes with the session.
//
// The agent's tools (tools.rs) operate the same tabs through the same task: run/agent.rs holds which tab is the
// agent's and whether the person has taken it over, leave.rs which sites the person lets it see, and read.rs and
// outline.rs what it sees of a page.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    BrowserRefusalReason, DaemonToHub, HubToDaemon, PermissionDecision, PermissionRequestInfo, SessionBrowser,
};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::log;
use crate::util::now_ms;

mod address;
mod agent;
pub(crate) mod cdp;
pub(crate) mod chromium;
pub(crate) mod input;
mod keys;
mod leave;
mod outline;
pub(crate) mod page;
mod png;
mod ports;
pub(crate) mod process;
mod read;
mod run;
pub(crate) mod tab;
pub mod tools;
pub(crate) mod view;

/// Whether the tests that need a Chromium are to pass without one: never in CI.
#[cfg(test)]
pub(crate) fn no_chromium() -> bool {
    tests::program().is_none()
}

#[cfg(test)]
mod tests;

pub use agent::Answer;
use chromium::Download;
pub use leave::QUESTION_PREFIX;
use outline::Numbers;
use run::{Msg, Run};
use view::Size;

/// The Chromiums that may run on one working server at a time.
const MAX_RUNNING: usize = 8;
/// How long a session may be missing from the lists before its browser and its data go: a list that fails to be read
/// for a while takes nothing away.
const MISSING: Duration = Duration::from_secs(10 * 60);
/// How long the end of gasho-daemon waits for the Chromiums to end.
const STOP_WAIT: Duration = Duration::from_secs(6);

const NO_SESSION: &str = "セッションが見つかりません。";

/// Sends to the Gasho server.
pub type SendFn = Arc<dyn Fn(DaemonToHub) + Send + Sync>;
/// The bytes waiting to be written to the Gasho server.
pub type PendingFn = Arc<dyn Fn() -> usize + Send + Sync>;
/// Called when what `Browsers::info` gives has changed.
pub type ChangedFn = Arc<dyn Fn() + Send + Sync>;

type FindFn = Box<dyn Fn(&Path) -> Option<PathBuf> + Send + Sync>;

/// Where Chromium comes from.
struct Source {
    /// Finds it; given the folder that a download is put in. Blocks.
    find: FindFn,
    download: Option<Download>,
    /// Whether this machine would not let a downloaded one have its sandbox.
    barred: fn() -> bool,
}

/// What a browser's task tells the others.
struct Slot {
    tx: mpsc::UnboundedSender<Msg>,
    /// Its Chromium runs or starts.
    live: bool,
    /// Run::in_use.
    in_use: bool,
    used: Instant,
    /// SessionInfo.browser, while it is ready.
    info: Option<SessionBrowser>,
    /// What its agent's tools ask the person.
    questions: Vec<PermissionRequestInfo>,
    /// The process group of its Chromium.
    group: Option<i32>,
}

/// What the browsers have in common.
struct Ctx {
    /// The state folder's browser/.
    dir: PathBuf,
    env: IndexMap<String, String>,
    source: Source,
    send: SendFn,
    pending: PendingFn,
    changed: ChangedFn,
    /// When this gasho-daemon started, for the IDs of the tabs.
    made: String,
    slots: Mutex<HashMap<u64, Slot>>,
    /// The browser (its slot) of each view.
    views: Mutex<HashMap<String, u64>>,
    installing: tokio::sync::Mutex<()>,
}

impl Ctx {
    /// Makes room for the browser `key` to run, if need be by letting go of the one that has not been used for the
    /// longest. False when all are in use.
    fn take_room(&self, key: u64) -> bool {
        let mut slots = self.slots.lock().unwrap();
        if slots.get(&key).is_some_and(|s| s.live) {
            return true;
        }
        if slots.values().filter(|s| s.live).count() >= MAX_RUNNING {
            let idle = slots.values_mut().filter(|s| s.live && !s.in_use);
            let Some(oldest) = idle.min_by_key(|s| s.used) else {
                return false;
            };
            oldest.live = false;
            let _ = oldest.tx.send(Msg::Rest);
        }
        if let Some(s) = slots.get_mut(&key) {
            s.live = true;
        }
        true
    }

    fn publish(
        &self,
        key: u64,
        live: bool,
        in_use: bool,
        group: Option<i32>,
        info: Option<SessionBrowser>,
        questions: Vec<PermissionRequestInfo>,
    ) {
        let mut slots = self.slots.lock().unwrap();
        let Some(s) = slots.get_mut(&key) else { return };
        if in_use || s.in_use {
            s.used = Instant::now();
        }
        (s.live, s.in_use, s.group) = (live, in_use, group);
        let changed = s.info != info || s.questions != questions;
        (s.info, s.questions) = (info, questions);
        drop(slots);
        if changed {
            (self.changed)();
        }
    }

    /// The view did not open.
    fn forget_view(&self, view: &str) {
        self.views.lock().unwrap().remove(view);
    }
}

/// A name that no other of this working server's has.
pub(crate) fn unique() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{:x}-{n}", std::process::id(), now_ms())
}

/// A word that nobody can guess.
pub(crate) fn secret() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    let hash = Sha256::new().chain_update(bytes).chain_update(unique());
    if read.is_err() {
        log!("browser: this machine gave no random numbers");
    }
    hash.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The view that a message is about.
fn view_of(m: &HubToDaemon) -> Option<&str> {
    use HubToDaemon as H;
    match m {
        H::BrowserClose { view }
        | H::BrowserShow { view, .. }
        | H::BrowserResize { view, .. }
        | H::BrowserTabAdd { view, .. }
        | H::BrowserTabClose { view, .. }
        | H::BrowserTabSelect { view, .. }
        | H::BrowserNavigate { view, .. }
        | H::BrowserHistory { view, .. }
        | H::BrowserInput { view, .. }
        | H::BrowserFrameAck { view, .. }
        | H::BrowserElementGet { view, .. }
        | H::BrowserElementReveal { view, .. }
        | H::BrowserMarksSet { view, .. }
        | H::BrowserConsoleGet { view, .. }
        | H::BrowserSelectionGet { view, .. }
        | H::BrowserSelectChoose { view, .. }
        | H::BrowserPortsGet { view, .. }
        | H::BrowserDataClear { view, .. }
        | H::BrowserControl { view, .. }
        | H::BrowserInstall { view } => Some(view),
        H::BrowserRefused { view, .. } => view.as_deref(),
        _ => None,
    }
}

/// The bytes of `s` in the JSON that the Gasho server writes, or a little more: it passes on no message of more than
/// 1 MB (Gasho.Hub's go/internal/relay/browser.go), and the app would hear nothing.
fn written(s: &str) -> usize {
    s.chars()
        .map(|c| match c {
            '"' | '\\' => 2,
            '\0'..='\x1f' | '\u{2028}' | '\u{2029}' => 6,
            c => c.len_utf8(),
        })
        .sum()
}

/// A view being opened (Browsers::begin), by its ID: each has one of its own.
pub struct Opening(String);

/// A session's browser: its folder, and its task once a view opened it.
struct Browser {
    folder: PathBuf,
    key: Option<u64>,
    missing_since: Option<Instant>,
    /// Its agent's turn goes on (Browsers::at_work).
    busy: bool,
    /// What its agent's tools name the elements by; held by the call that is at work.
    numbers: Arc<tokio::sync::Mutex<Numbers>>,
}

impl Browser {
    fn new(folder: PathBuf) -> Browser {
        Browser {
            folder,
            key: None,
            missing_since: None,
            busy: false,
            numbers: Arc::default(),
        }
    }
}

pub struct Browsers {
    ctx: Arc<Ctx>,
    /// By session.
    sessions: Mutex<HashMap<String, Browser>>,
    /// The views being opened: one closed meanwhile is taken out, and then not opened.
    opening: Mutex<HashSet<String>>,
    keys: AtomicU64,
}

/// The file in a browser's folder that says whose it is.
const SESSION_FILE: &str = "session";

impl Browsers {
    /// `state_dir`: the browsers' files are in its browser/. `env`: what the Chromiums run with.
    pub fn new(
        state_dir: &Path,
        env: IndexMap<String, String>,
        send: SendFn,
        pending: PendingFn,
        changed: ChangedFn,
    ) -> Browsers {
        let source = Source {
            find: Box::new(chromium::find),
            download: chromium::for_this_machine(),
            barred: || chromium::bars_sandbox(Path::new("/proc")),
        };
        Browsers::with(state_dir.join("browser"), env, source, send, pending, changed)
    }

    fn with(
        dir: PathBuf,
        env: IndexMap<String, String>,
        source: Source,
        send: SendFn,
        pending: PendingFn,
        changed: ChangedFn,
    ) -> Browsers {
        let mut sessions = HashMap::new();
        for folder in std::fs::read_dir(dir.join("profiles")).into_iter().flatten().flatten() {
            let folder = folder.path();
            match std::fs::read_to_string(folder.join(SESSION_FILE)) {
                Ok(session) => {
                    sessions.insert(session, Browser::new(folder));
                }
                // Nobody's: its making or its removal was cut off.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let _ = std::fs::remove_dir_all(&folder);
                }
                Err(_) => {}
            }
        }
        Browsers {
            ctx: Arc::new(Ctx {
                dir,
                env,
                source,
                send,
                pending,
                changed,
                made: format!("{:x}", now_ms()),
                slots: Mutex::default(),
                views: Mutex::default(),
                installing: tokio::sync::Mutex::default(),
            }),
            sessions: Mutex::new(sessions),
            opening: Mutex::default(),
            keys: AtomicU64::new(1),
        }
    }

    /// browser.open, as soon as it comes: from now on a close finds the view, though its session is still to be looked
    /// for (then open_begun, or no_session).
    pub fn begin(&self, view: String) -> Opening {
        self.opening.lock().unwrap().insert(view.clone());
        Opening(view)
    }

    /// Opens a view of the session's browser, starting it if it does not run; answered with browser.opened. The caller
    /// has made sure that there is such a session. One closed meanwhile is not opened, and gets no answer.
    pub fn open_begun(
        &self,
        Opening(view): Opening,
        session: &str,
        (width, height, scale): (i64, i64, f64),
        url: Option<String>,
    ) {
        // Held until the browser is told of it: a close finds it here, or there.
        let mut opening = self.opening.lock().unwrap();
        if !opening.remove(&view) {
            return;
        }
        let key = match self.key_of(session) {
            Ok(k) => k,
            Err(e) => {
                log!("browser: could not make a session's folder: {e}");
                return self.refuse(
                    view,
                    BrowserRefusalReason::Failed,
                    format!("ブラウザーのフォルダーを作れませんでした：{e}"),
                );
            }
        };
        self.ctx.views.lock().unwrap().insert(view.clone(), key);
        let size = Size::new(width, height, scale);
        self.tell(key, Msg::Open { view, size, url });
    }

    /// Opens a view whose session is known already.
    #[cfg(test)]
    fn open(&self, view: String, session: &str, size: (i64, i64, f64), url: Option<String>) {
        self.open_begun(self.begin(view), session, size, url);
    }

    pub fn no_session(&self, Opening(view): Opening) {
        if self.opening.lock().unwrap().remove(&view) {
            self.refuse(view, BrowserRefusalReason::NoSession, NO_SESSION.into());
        }
    }

    fn refuse(&self, view: String, reason: BrowserRefusalReason, error: String) {
        (self.ctx.send)(DaemonToHub::BrowserOpened {
            error: Some(error),
            reason: Some(reason),
            view,
        });
    }

    /// The task of the session's browser, made if there is none.
    fn key_of(&self, session: &str) -> std::io::Result<u64> {
        let mut sessions = self.sessions.lock().unwrap();
        let folder = match sessions.get(session) {
            Some(Browser { key: Some(k), .. }) => return Ok(*k),
            Some(b) => b.folder.clone(),
            None => new_folder(&self.ctx.dir, session)?,
        };
        let key = self.keys.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let slot = Slot {
            tx: tx.clone(),
            live: false,
            in_use: false,
            used: Instant::now(),
            info: None,
            questions: Vec::new(),
            group: None,
        };
        self.ctx.slots.lock().unwrap().insert(key, slot);
        tokio::spawn(Run::new(self.ctx.clone(), key, folder.clone(), tx, rx).run());
        let browser = sessions.entry(session.to_string());
        browser.or_insert_with(|| Browser::new(folder)).key = Some(key);
        Ok(key)
    }

    fn tell(&self, key: u64, m: Msg) {
        if let Some(s) = self.ctx.slots.lock().unwrap().get(&key) {
            let _ = s.tx.send(m);
        }
    }

    /// A message of the Gasho server about a view; one that is not is given back.
    pub fn on_message(&self, m: HubToDaemon) -> Option<HubToDaemon> {
        let Some(view) = view_of(&m) else {
            // A refusal of a message whose view the Gasho server could not read.
            return (!matches!(m, HubToDaemon::BrowserRefused { .. })).then_some(m);
        };
        if matches!(m, HubToDaemon::BrowserClose { .. }) {
            self.opening.lock().unwrap().remove(view);
        }
        let key = {
            let mut views = self.ctx.views.lock().unwrap();
            match m {
                HubToDaemon::BrowserClose { .. } => views.remove(view),
                _ => views.get(view).copied(),
            }
        };
        let key = key?;
        match m {
            HubToDaemon::BrowserPortsGet { request_id, view } => self.ports(view, request_id),
            m => self.tell(key, Msg::Hub(Box::new(m))),
        }
        None
    }

    /// The ports the person's processes listen on, whether or not there is a Chromium.
    fn ports(&self, view: String, request_id: String) {
        let groups: Vec<i32> = {
            let slots = self.ctx.slots.lock().unwrap();
            slots.values().filter_map(|s| s.group).collect()
        };
        let send = self.ctx.send.clone();
        tokio::spawn(async move {
            let (ports, error) = match ports::listening(&groups).await {
                Ok(p) => (p, None),
                Err(e) => (Vec::new(), Some(e)),
            };
            send(DaemonToHub::BrowserPorts {
                error,
                ports,
                request_id,
                view,
            });
        });
    }

    /// The connection to the Gasho server ended, and every view with it. The browsers go on.
    pub fn close_views(&self) {
        self.opening.lock().unwrap().clear();
        self.ctx.views.lock().unwrap().clear();
        for s in self.ctx.slots.lock().unwrap().values() {
            let _ = s.tx.send(Msg::Unwatched);
        }
    }

    /// SessionInfo.browser, while the session's browser runs.
    pub fn info(&self, session: &str) -> Option<SessionBrowser> {
        let key = self.sessions.lock().unwrap().get(session)?.key?;
        self.ctx.slots.lock().unwrap().get(&key)?.info.clone()
    }

    /// What the tools of the session's agent ask the person, for its permissionRequests.
    pub fn questions(&self, session: &str) -> Vec<PermissionRequestInfo> {
        let key = self.sessions.lock().unwrap().get(session).and_then(|b| b.key);
        let slots = self.ctx.slots.lock().unwrap();
        let asked = key.and_then(|k| slots.get(&k)).map(|s| s.questions.clone());
        asked.unwrap_or_default()
    }

    /// Does what a tool asks of the session's browser, one call after the other. The caller has made sure that the
    /// session was given the tools.
    pub async fn call(&self, session: &str, call: tools::Call) -> Answer {
        let failed = |e: String| Answer {
            result: agent::refusal(&e),
            record: "ブラウザーを始められなかった".into(),
        };
        let key = match self.key_of(session) {
            Ok(k) => k,
            Err(e) => return failed(format!("ブラウザーのフォルダーを作れませんでした：{e}")),
        };
        let numbers = self
            .sessions
            .lock()
            .unwrap()
            .get(session)
            .map(|b| b.numbers.clone())
            .unwrap_or_default();
        let tx = self.ctx.slots.lock().unwrap().get(&key).map(|s| s.tx.clone());
        let Some(tx) = tx else {
            return failed(NO_SESSION.into());
        };
        // One call at a time. The wait for its turn counts too: nothing is done for a caller who has given up.
        let end = tokio::time::Instant::now() + agent::CALL;
        let Ok(mut numbers) = tokio::time::timeout_at(end, numbers.lock()).await else {
            return Answer {
                result: agent::refusal("前の操作が終わらないので、やめました。まだ何もしていません。"),
                record: "前の操作が終わらず、しなかった".into(),
            };
        };
        agent::operate(tx, &mut numbers, call, end).await
    }

    /// The person's answer to a question of `questions`. Err: why it cannot be taken. Ok: a line for the session, when
    /// the call that asked has stopped waiting.
    pub async fn answer(
        &self,
        session: &str,
        id: &str,
        decision: PermissionDecision,
        message: Option<String>,
    ) -> Result<Option<String>, String> {
        let gone = || "この確認は、もうありません。".to_string();
        let key = self.sessions.lock().unwrap().get(session).and_then(|b| b.key);
        let (reply, answered) = oneshot::channel();
        let id = id.to_string();
        let ask = Msg::Answer {
            id,
            decision,
            message,
            reply,
        };
        self.tell(key.ok_or_else(gone)?, ask);
        let a = answered.await.map_err(|_| gone())??;
        Ok(a.late.then(|| a.line()))
    }

    /// Whether the session's agent is at work, whenever that is read: its hold on the browser ends with its turn.
    pub fn at_work(&self, session: &str, busy: bool) {
        let ended = {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(b) = sessions.get_mut(session) else { return };
            let before = std::mem::replace(&mut b.busy, busy);
            b.key.filter(|_| before && !busy)
        };
        if let Some(key) = ended {
            self.tell(key, Msg::TurnOver);
        }
    }

    /// The agent of the session ended its turn.
    pub fn turn_over(&self, session: &str) {
        let key = self.sessions.lock().unwrap().get(session).and_then(|b| b.key);
        if let Some(key) = key {
            self.tell(key, Msg::TurnOver);
        }
    }

    /// The session has another ID now.
    pub fn rekey(&self, from: &str, to: &str) {
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.contains_key(to) {
            return;
        }
        if let Some(b) = sessions.remove(from) {
            if let Err(e) = replace(&b.folder.join(SESSION_FILE), to) {
                log!("browser: could not write whose a folder is: {e}");
            }
            sessions.insert(to.to_string(), b);
        }
    }

    /// The sessions that have a browser or its data.
    pub fn sessions(&self) -> Vec<String> {
        self.sessions.lock().unwrap().keys().cloned().collect()
    }

    /// Tells whether a session of `sessions` is still in the lists. One that is not for MISSING is over.
    pub async fn seen(&self, session: &str, there: bool) {
        let over = {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(b) = sessions.get_mut(session) else { return };
            if there {
                b.missing_since = None;
            } else {
                b.missing_since.get_or_insert_with(Instant::now);
            }
            b.missing_since.is_some_and(|t| t.elapsed() >= MISSING)
        };
        if over {
            self.remove(session).await;
        }
    }

    /// The session is over: its Chromium ends, and its data goes.
    pub async fn remove(&self, session: &str) {
        let Some(b) = self.sessions.lock().unwrap().remove(session) else {
            return;
        };
        let Some(key) = b.key else {
            let gone = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(b.folder));
            if let Ok(Err(e)) = gone.await {
                log!("browser: could not remove a session's data folder: {e}");
            }
            return;
        };
        self.end(key, true).await;
    }

    async fn end(&self, key: u64, forget: bool) {
        let (done, ended) = oneshot::channel();
        self.tell(key, Msg::End { forget, done });
        let _ = ended.await;
        self.ctx.slots.lock().unwrap().remove(&key);
        self.ctx.views.lock().unwrap().retain(|_, k| *k != key);
    }

    /// gasho-daemon ends: no Chromium stays. (One whose gasho-daemon was killed ends by itself, as its pipes close.)
    pub async fn stop_all(&self) {
        let keys: Vec<u64> = self.ctx.slots.lock().unwrap().keys().copied().collect();
        let all = futures_util::future::join_all(keys.into_iter().map(|k| self.end(k, false)));
        let _ = tokio::time::timeout(STOP_WAIT, all).await;
    }
}

/// Writes `text` beside `file` (0600) and renames it over, so that a write that fails or is cut short leaves the file
/// as it was. (As terminal.rs's replace_private, which is the sessions', not the browser's to use: .ael/daemon.)
fn replace(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let new = file.with_file_name(format!(".new-{}", unique()));
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    out.write_all(text.as_bytes())
        .and_then(|()| std::fs::rename(&new, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&new);
        })
}

/// Makes a browser's folder, which only this user may read: a session's cookies are in it.
fn new_folder(dir: &Path, session: &str) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    let profiles = dir.join("profiles");
    builder.recursive(true).create(&profiles)?;
    let hash = Sha256::digest(session.as_bytes());
    let name: String = hash.iter().take(8).map(|b| format!("{b:02x}")).collect();
    // A session that had this ID before may have kept its folder under another (rekey).
    let folder = (0..)
        .map(|n| match n {
            0 => profiles.join(&name),
            n => profiles.join(format!("{name}-{n}")),
        })
        .find(|f| !f.exists())
        .unwrap_or_else(|| profiles.join(&name));
    builder.recursive(false).create(&folder)?;
    std::fs::write(folder.join(SESSION_FILE), session)?;
    Ok(folder)
}
