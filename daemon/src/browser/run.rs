// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The browser of one session: its Chromium, its tabs and the views on them, all held by one task. What the apps ask,
// what Chromium tells, and what comes of anything that takes time arrive here as messages, so nothing here waits: a
// page that hangs holds up nobody. Whatever operates a tab does it through this task, and through the tab's queue of
// inputs.
//
// Nothing of what a page shows, what is typed, or where a tab goes is logged.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    BrowserInput, BrowserInputAction, BrowserInstall, BrowserMarkRect, BrowserPageErrorKind as Kind, BrowserRect,
    BrowserRefusalReason as Reason, BrowserSelectList, BrowserStatus, DaemonToHub, DaemonToHubMime, HubToDaemon,
    HubToDaemonAction, Int, PermissionDecision, SessionBrowser,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::{OwnedMutexGuard, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::cdp::Event;
use super::input::Step;
use super::leave::Leave;
use super::page::{Page, TELL, WORLD, rect};
use super::process::{self, Chromium};
use super::tab::{self, List, Tab};
use super::view::{Frame, Size, View, jpeg_size};
use super::{Ctx, address, chromium};
use crate::log;

pub mod agent;

use agent::{Agent, AnswerReply, Ask};

/// How long changes of the state are gathered.
const STATE_GATHER: Duration = Duration::from_millis(50);
/// Pictures wait while this much waits to be written to the Gasho server: the conversations and terminals go first.
const PENDING_LIMIT: usize = 512 * 1024;
const PENDING_CHECK: Duration = Duration::from_millis(100);
/// The most base64 characters of a picture that the Gasho server passes on.
const PICTURE_LIMIT: usize = 4 * 1024 * 1024;
/// How long Chromium runs while it is not in use (Run::in_use).
const IDLE: Duration = Duration::from_secs(30 * 60);
const TABS: usize = 20;
/// A page may take as long as Chromium lets it to begin to answer.
const GO_WAIT: Duration = Duration::from_secs(300);
/// A window that a page opens this soon after something was pressed in it is shown to who pressed.
const PRESSED: Duration = Duration::from_secs(5);
/// How often the progress of the download is told.
const PROGRESS: Duration = Duration::from_millis(200);

const NO_TAB: &str = "そのタブは、もうありません。";
const TOO_MANY: &str =
    "この working server で同時に動かせるブラウザーの数を超えました。使っていないブラウザーを閉じてください。";

pub enum Msg {
    Open {
        view: String,
        size: Size,
        url: Option<String>,
    },
    /// A message of a view, or an answer of the Gasho server about one.
    Hub(Box<HubToDaemon>),
    /// The connection to the Gasho server ended: with it, every view.
    Unwatched,
    /// Another browser needs the room, and this one is not in use.
    Rest,
    /// The end of this task and its Chromium. `forget`: the session is gone, and the data folder goes too.
    End {
        forget: bool,
        done: oneshot::Sender<()>,
    },
    /// What came of what this Chromium (counted) was asked.
    Done(u64, Done),
    Progress(u64),
    Installed(Result<(), String>),
    /// A step of the agent's tools.
    Agent(Ask),
    /// The person's answer to a question about a site.
    Answer {
        id: String,
        decision: PermissionDecision,
        message: Option<String>,
        reply: AnswerReply,
    },
    /// The agent's turn is over.
    TurnOver,
}

pub enum Done {
    Started(Result<Box<Started>, NotStarted>),
    Created {
        tab: String,
        target: Result<String, String>,
    },
    /// The first document of a tab's target answered: it may be told to go.
    Settled {
        tab: String,
        session: String,
    },
    /// Chromium's answer to where a tab was told to go: its name for why it did not.
    Went {
        tab: String,
        trip: u64,
        failed: Option<String>,
    },
    History {
        tab: String,
        back: bool,
        forward: bool,
    },
    Measured {
        view: String,
        tab: String,
        frame: Arc<Frame>,
        marks: Vec<BrowserMarkRect>,
    },
}

pub struct Started {
    running: Running,
    events: mpsc::UnboundedReceiver<Event>,
}

pub enum NotStarted {
    Missing,
    Failed(String),
}

/// A Chromium that runs. The hold on the data folder goes after it.
struct Running {
    chromium: Chromium,
    /// The targets that are no tab: the page it was started with, which keeps it running without a tab, and those that
    /// were closed.
    others: HashSet<String>,
    /// It holds every document (Run::hold_documents).
    holds: bool,
    _hold: OwnedMutexGuard<()>,
}

/// A target whose tab is not known yet.
struct Unclaimed {
    session: String,
    /// The document that it is held at (Fetch.requestPaused).
    paused: Option<Value>,
}

enum Status {
    /// Let go while it was not in use.
    Resting,
    Starting,
    Ready,
    Missing(Option<String>),
    Installing(u64),
    Failed(String),
}

pub struct Run {
    ctx: Arc<Ctx>,
    /// Its place in Ctx::slots.
    key: u64,
    folder: PathBuf,
    /// Held by whoever uses the data folder: one Chromium at a time, and none while it is removed.
    hold: Arc<tokio::sync::Mutex<()>>,
    tx: mpsc::UnboundedSender<Msg>,
    rx: mpsc::UnboundedReceiver<Msg>,
    status: Status,
    running: Option<Running>,
    events: Option<mpsc::UnboundedReceiver<Event>>,
    starting: Option<JoinHandle<()>>,
    /// Counts the Chromiums: what is told of one before is late.
    epoch: u64,
    tabs: Vec<Tab>,
    tab_ids: u64,
    last_tab: Option<String>,
    /// Targets that came before the answer to who asked for them.
    unclaimed: HashMap<String, Unclaimed>,
    views: IndexMap<String, View>,
    frames: u64,
    lists: u64,
    state_due: Option<Instant>,
    frames_due: Option<Instant>,
    unused_since: Option<Instant>,
    agent: Option<Agent>,
    /// The tab that the agent was in last.
    last_led: Option<String>,
    /// Where the agent last pressed something, and when: it outlives the agent.
    pressed: Option<(String, Instant)>,
    leave: Leave,
}

impl Run {
    pub fn new(
        ctx: Arc<Ctx>,
        key: u64,
        folder: PathBuf,
        tx: mpsc::UnboundedSender<Msg>,
        rx: mpsc::UnboundedReceiver<Msg>,
    ) -> Run {
        Run {
            ctx,
            key,
            folder,
            hold: Arc::default(),
            tx,
            rx,
            status: Status::Resting,
            running: None,
            events: None,
            starting: None,
            epoch: 0,
            tabs: Vec::new(),
            tab_ids: 0,
            last_tab: None,
            unclaimed: HashMap::new(),
            views: IndexMap::new(),
            frames: 0,
            lists: 0,
            state_due: None,
            frames_due: None,
            unused_since: None,
            agent: None,
            last_led: None,
            pressed: None,
            leave: Leave::default(),
        }
    }

    pub async fn run(mut self) {
        loop {
            let idle = self.unused_since.filter(|_| self.running.is_some()).map(|t| t + IDLE);
            let recasts = self.tabs.iter().filter_map(|t| t.target.as_ref()?.recast);
            let lapse = self.agent_due();
            let due = [self.state_due, self.frames_due, idle, lapse].into_iter().flatten();
            let due = due.chain(recasts).min();
            tokio::select! {
                m = self.rx.recv() => match m {
                    Some(Msg::End { forget, done }) => {
                        self.quit(forget).await;
                        let _ = done.send(());
                        return;
                    }
                    Some(m) => self.on_msg(m),
                    None => return,
                },
                e = next(&mut self.events) => match e {
                    Some(e) => self.on_event(e),
                    None => self.lost(),
                },
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {}
            }
            let now = Instant::now();
            let is_due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
            // Not of one that a message just now took the place of.
            if is_due(lapse) && is_due(self.agent_due()) {
                self.agent_lapses();
            }
            if is_due(self.state_due) {
                self.send_states();
            }
            if is_due(self.frames_due) {
                self.frames_due = None;
                let views: Vec<String> = self.views.keys().cloned().collect();
                for v in views {
                    self.deliver(&v);
                }
            }
            for t in &mut self.tabs {
                t.recast(now);
            }
            if is_due(idle) && !self.in_use() {
                self.rest();
            }
            self.publish();
        }
    }

    fn send(&self, m: DaemonToHub) {
        (self.ctx.send)(m);
    }

    fn refuse(&self, view: &str, message: &str, error: &str) {
        self.send(DaemonToHub::BrowserRefused {
            error: error.into(),
            message: message.into(),
            request_id: None,
            seq: None,
            view: Some(view.into()),
        });
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Open { view, size, url } => self.open(view, size, url),
            Msg::Hub(m) => self.on_hub(*m),
            Msg::Agent(ask) => self.on_ask(ask),
            Msg::Answer {
                id,
                decision,
                message,
                reply,
            } => self.on_answer(&id, decision, message, reply),
            Msg::TurnOver => self.turn_over(),
            Msg::Unwatched => {
                self.views.clear();
                self.hold_loses(None);
                self.close_lists(|_, _| true);
                self.tend_all();
            }
            Msg::Rest => {
                if !self.in_use() {
                    self.rest();
                }
            }
            Msg::End { .. } => {}
            Msg::Done(epoch, done) => {
                if epoch == self.epoch {
                    self.on_done(done);
                }
            }
            Msg::Progress(received) => {
                if let Status::Installing(r) = &mut self.status {
                    *r = received;
                    self.changed();
                }
            }
            Msg::Installed(r) => match r {
                Ok(()) => self.begin(),
                Err(e) => {
                    self.status = Status::Missing(Some(e));
                    self.changed();
                }
            },
        }
    }

    // --- Chromium ---

    /// Starts Chromium, if there is room for one more.
    fn begin(&mut self) {
        if self.ctx.take_room(self.key) {
            self.start(None);
        } else {
            self.status = Status::Failed(TOO_MANY.into());
            self.changed();
        }
    }

    /// Starts Chromium once `after` is done and no other uses the data folder.
    fn start(&mut self, after: Option<JoinHandle<()>>) {
        self.epoch += 1;
        self.status = Status::Starting;
        let (epoch, ctx, tx, folder) = (self.epoch, self.ctx.clone(), self.tx.clone(), self.folder.clone());
        let hold = self.hold.clone();
        self.starting = Some(tokio::spawn(async move {
            if let Some(after) = after {
                let _ = after.await;
            }
            let r = launch(&ctx, &folder, hold.lock_owned().await).await;
            let _ = tx.send(Msg::Done(epoch, Done::Started(r)));
        }));
        self.changed();
    }

    /// Empties the data folder once Chromium has let go of it, and answers the view: the cookies, what the sites keep
    /// and the cache are all there.
    fn wipe(&self, view: String, request_id: String) -> JoinHandle<()> {
        let (send, data, hold) = (self.ctx.send.clone(), self.folder.join("data"), self.hold.clone());
        tokio::spawn(async move {
            let _hold = hold.lock_owned().await;
            let error = remove(&data).await.err();
            send(DaemonToHub::BrowserDataCleared {
                error: error.map(|e| format!("cookie と保存したデータを消せませんでした：{e}")),
                request_id,
                view,
            });
        })
    }

    /// Lets go of Chromium, or of its start; the tabs stay. What runs ends beside, and the next waits for it.
    fn stop(&mut self) {
        self.close_lists(|_, _| true);
        self.epoch += 1;
        if let Some(s) = self.starting.take() {
            s.abort();
        }
        if let Some(r) = self.running.take() {
            tokio::spawn(r.end());
        }
        self.events = None;
        self.unclaimed.clear();
        for t in &mut self.tabs {
            t.lose();
        }
        // What is still told of this Chromium is not heard (epoch): the pictures of the next wait for no marks of it.
        for v in self.views.values_mut() {
            v.measuring = false;
        }
    }

    fn rest(&mut self) {
        if matches!(self.status, Status::Ready | Status::Starting) {
            self.stop();
            self.status = Status::Resting;
        }
    }

    /// Chromium ended by itself.
    fn lost(&mut self) {
        log!("browser: a session's Chromium ended by itself");
        self.stop();
        self.status = Status::Failed("Chromium が途中で終わりました。開き直してください。".into());
        self.changed();
    }

    async fn quit(&mut self, forget: bool) {
        if forget {
            for view in std::mem::take(&mut self.views).into_keys() {
                self.send(DaemonToHub::BrowserClosed {
                    error: "セッションが終わりました。".into(),
                    view,
                });
            }
        }
        self.stop();
        let _hold = self.hold.lock().await;
        if forget && let Err(e) = remove(&self.folder).await {
            log!("browser: could not remove a session's data folder: {e}");
        }
    }

    fn on_started(&mut self, r: Result<Box<Started>, NotStarted>) {
        self.starting = None;
        match r {
            Ok(s) => {
                self.running = Some(s.running);
                self.events = Some(s.events);
                self.status = Status::Ready;
                if self.agent.is_some() {
                    self.hold_documents();
                }
                self.tend_all();
            }
            // Said before the download, which would be of no use.
            Err(NotStarted::Missing) if self.ctx.source.download.is_some() && (self.ctx.source.barred)() => {
                self.status = Status::Failed(process::INSTALL_ONE.into());
            }
            Err(NotStarted::Missing) => {
                self.status = Status::Missing(self.ctx.source.download.is_none().then(|| {
                    "この working server 用の Chromium は配られていません。Chrome か Chromium を入れてください。".into()
                }));
            }
            Err(NotStarted::Failed(e)) => {
                log!("browser: a session's Chromium did not start");
                self.status = Status::Failed(e);
            }
        }
        self.changed();
    }

    fn install(&mut self) {
        let Some(d) = self.ctx.source.download.clone() else {
            return;
        };
        if !matches!(self.status, Status::Missing(_)) {
            return;
        }
        self.status = Status::Installing(0);
        // At once: it may be over before a state that waits would go.
        self.send_states();
        let (ctx, tx) = (self.ctx.clone(), self.tx.clone());
        tokio::spawn(async move {
            // One at a time: the next finds it there.
            let _one = ctx.installing.lock().await;
            let (dir, tell) = (ctx.dir.join("chromium"), tx.clone());
            let done = tokio::task::spawn_blocking(move || {
                let mut last = std::time::Instant::now();
                chromium::fetch(&dir, &d, &mut |received| {
                    if last.elapsed() >= PROGRESS {
                        last = std::time::Instant::now();
                        let _ = tell.send(Msg::Progress(received));
                    }
                })
            });
            let r = done.await.unwrap_or_else(|e| Err(e.to_string())).map(|_| ());
            let _ = tx.send(Msg::Installed(r));
        });
    }

    // --- The state ---

    /// Whether it is being used, so that it is let go neither after a while nor for the room of another: an app shows
    /// it, or an agent operates it, with or without a view.
    fn in_use(&self) -> bool {
        self.agent.is_some() || self.views.values().any(|v| v.shown)
    }

    /// Tells the others of gasho-daemon what they see of it (Ctx::slots).
    fn publish(&mut self) {
        let in_use = self.in_use();
        if in_use {
            self.unused_since = None;
        } else {
            self.unused_since.get_or_insert_with(Instant::now);
        }
        let live = matches!(self.status, Status::Ready | Status::Starting);
        let info = matches!(self.status, Status::Ready).then(|| SessionBrowser {
            agent: self.agent_state().map(|a| a.state),
            tabs: Int(i64::try_from(self.tabs.len()).unwrap_or(i64::MAX)),
        });
        let group = self.running.as_ref().map(|r| r.chromium.group());
        self.ctx
            .publish(self.key, live, in_use, group, info, self.leave.questions());
    }

    /// The state is sent soon, with what else changes meanwhile.
    fn changed(&mut self) {
        self.state_due.get_or_insert_with(|| Instant::now() + STATE_GATHER);
    }

    fn send_states(&mut self) {
        self.state_due = None;
        let tabs: Vec<_> = self.tabs.iter().map(Tab::info).collect();
        let (status, error, install) = match &self.status {
            Status::Resting | Status::Starting => (BrowserStatus::Starting, None, None),
            Status::Ready => (BrowserStatus::Ready, None, None),
            Status::Missing(e) => (BrowserStatus::Missing, e.clone(), None),
            Status::Failed(e) => (BrowserStatus::Failed, Some(e.clone()), None),
            Status::Installing(received) => {
                let int = |n: u64| Int(i64::try_from(n).unwrap_or(i64::MAX));
                let total = self.ctx.source.download.as_ref().map(|d| int(d.asset.size));
                let received = int(*received);
                (
                    BrowserStatus::Installing,
                    None,
                    Some(BrowserInstall { received, total }),
                )
            }
        };
        let agent = self.agent_state();
        for (id, v) in &mut self.views {
            v.told_tab = v.tab.clone();
            (self.ctx.send)(DaemonToHub::BrowserState {
                agent: agent.clone(),
                error: error.clone(),
                install: install.clone(),
                status,
                tab: v.tab.clone(),
                tabs: tabs.clone(),
                view: id.clone(),
            });
        }
    }

    // --- The views ---

    fn open(&mut self, view: String, size: Size, url: Option<String>) {
        let refused = |reason: Reason, error: &str| DaemonToHub::BrowserOpened {
            error: Some(error.into()),
            reason: Some(reason),
            view: view.clone(),
        };
        let url = match url.map(|u| address::to_open(&u)).transpose() {
            Ok(u) => u,
            Err(e) => {
                self.ctx.forget_view(&view);
                return self.send(refused(Reason::Invalid, &e));
            }
        };
        if !matches!(self.status, Status::Starting | Status::Ready | Status::Installing(_)) {
            if !self.ctx.take_room(self.key) {
                self.ctx.forget_view(&view);
                return self.send(refused(Reason::Limit, TOO_MANY));
            }
            self.start(None);
        }
        let there = |t: &&Tab| url.as_deref().is_some_and(|u| t.address() == u);
        let tab = if let Some(t) = self.tabs.iter().find(there) {
            t.id.clone()
        } else if self.tabs.is_empty() || (url.is_some() && self.tabs.len() < TABS) {
            let id = self.add_tab(size, None);
            if let Some(url) = url {
                self.go(&id, url);
            }
            id
        } else {
            // The one that the agent operates, else the one that was looked at last.
            let led = self.agent.as_ref().map(|a| a.tab.clone());
            let last = led.or_else(|| self.last_tab.clone());
            let last = last.filter(|l| self.tab(l).is_some());
            last.unwrap_or_else(|| self.tabs[0].id.clone())
        };
        self.send(DaemonToHub::BrowserOpened {
            error: None,
            reason: None,
            view: view.clone(),
        });
        self.views.insert(view.clone(), View::new(size));
        self.look(&view, &tab);
        self.send_states();
        self.recall_cursor(&view);
        self.deliver(&view);
    }

    /// The view shows the tab, which takes its size.
    fn look(&mut self, view: &str, tab: &str) {
        let Some(v) = self.views.get_mut(view) else { return };
        let before = v.tab.replace(tab.to_string());
        v.again();
        self.close_lists(|t, l| l.view == view && t != tab);
        self.last_tab = Some(tab.to_string());
        self.take_size(view);
        if let Some(b) = before.filter(|b| b != tab) {
            self.tend(&b);
        }
        self.changed();
        if let Some(Some(field)) = self.tab(tab).map(|t| t.field.clone()) {
            self.send_field(Some(view), tab, Some(field));
        }
    }

    /// The tab that the view shows takes the view's size: that of who looked last.
    fn take_size(&mut self, view: &str) {
        let Some(v) = self.views.get(view) else { return };
        let (size, shown, Some(tab)) = (v.size, v.shown, v.tab.clone()) else {
            return;
        };
        if shown && self.tab(&tab).is_some_and(|t| t.size != size) {
            self.close_lists(|t, _| t == tab);
            if let Some(t) = self.tab_mut(&tab) {
                t.level = 0;
                t.size = size;
            }
        }
        self.tend(&tab);
    }

    /// Sends the view the newest picture of its tab, if it wants one and it may go now.
    fn deliver(&mut self, view: &str) {
        let Some(v) = self.views.get(view) else { return };
        let Some(tab) = v.tab.clone() else { return };
        let Some(frame) = self.tab(&tab).and_then(|t| t.latest.clone()) else {
            return;
        };
        if !v.wants(frame.n) {
            return;
        }
        if (self.ctx.pending)() > PENDING_LIMIT {
            self.frames_due.get_or_insert_with(|| Instant::now() + PENDING_CHECK);
            return;
        }
        let marks = v.marks.get(&tab).cloned().unwrap_or_default();
        let page = self.tab(&tab).and_then(Tab::page);
        let Some(v) = self.views.get_mut(view) else { return };
        v.takes(frame.n);
        if marks.is_empty() {
            return self.send_picture(view, &tab, &frame, None);
        }
        v.measuring = true;
        let (tx, epoch, view) = (self.tx.clone(), self.epoch, view.to_string());
        // Without a page to read, each mark is told without a place.
        tokio::spawn(async move {
            let here = marks.iter().map(|m| BrowserMarkRect {
                id: m.id.clone(),
                rect: None,
            });
            let marks = match page {
                Some(p) => p.marks(&marks, frame.scroll).await,
                None => here.collect(),
            };
            let _ = tx.send(Msg::Done(
                epoch,
                Done::Measured {
                    view,
                    tab,
                    frame,
                    marks,
                },
            ));
        });
    }

    fn send_picture(&mut self, view: &str, tab: &str, frame: &Frame, marks: Option<Vec<BrowserMarkRect>>) {
        if frame.data.len() > PICTURE_LIMIT {
            return self.coarser(tab);
        }
        let Some(v) = self.views.get(view) else { return };
        if v.tab.as_deref() != Some(tab) || !v.shown {
            return;
        }
        // The app drops the pictures of another tab than the state's.
        if v.told_tab != v.tab {
            self.send_states();
        }
        let Some(v) = self.views.get_mut(view) else { return };
        let seq = Int(v.next());
        self.send(DaemonToHub::BrowserFrame {
            css_height: frame.css_height,
            css_width: frame.css_width,
            data: frame.data.clone(),
            height: Int(frame.height),
            marks,
            mime: DaemonToHubMime::ImageJpeg,
            seq,
            tab: tab.into(),
            view: view.into(),
            width: Int(frame.width),
        });
    }

    /// A picture of the tab was too large: the next is smaller, and comes at once.
    fn coarser(&mut self, tab: &str) {
        let Some(t) = self.tab_mut(tab) else { return };
        if t.coarser() {
            for v in self.views.values_mut().filter(|v| v.tab.as_deref() == Some(tab)) {
                v.again();
            }
            self.tend(tab);
        }
    }

    /// Tells the views that show the tab (or `only` one) of the text field that has the focus.
    fn send_field(&self, only: Option<&str>, tab: &str, field: Option<Option<BrowserRect>>) {
        for (id, v) in &self.views {
            if v.tab.as_deref() == Some(tab) && v.shown && only.is_none_or(|o| o == id) {
                self.send(DaemonToHub::BrowserFocus {
                    editable: field.is_some(),
                    rect: field.clone().flatten(),
                    tab: tab.into(),
                    view: id.clone(),
                });
            }
        }
    }

    // --- The lists of <select>s ---

    /// A page tells of a list of the document `world`: that it is open, or not any more.
    fn on_list(&mut self, tab: &str, world: i64, mut told: Value) {
        let Some(n) = told["n"].as_i64() else { return };
        let Some(t) = self.tab(tab) else { return };
        let Some(page) = t.target.as_ref().map(|t| Page {
            cdp: t.cdp.clone(),
            session: t.session.clone(),
            world,
        }) else {
            return;
        };
        let here = t.list.as_ref().filter(|l| l.page.world == world);
        let list = match told.get_mut("list").map(Value::take) {
            // One that was closed here meanwhile is not it.
            None if here.is_some_and(|l| l.n == n) => return self.close_lists(|t, _| t == tab),
            None => return,
            Some(l) => serde_json::from_value::<BrowserSelectList>(l).ok(),
        };
        // It is for who pressed something just now, or has the one it takes the place of.
        let view = if told["again"] == true {
            here.map(|l| l.view.clone())
        } else {
            let pressed = t.touched.as_ref().filter(|(_, at)| at.elapsed() < PRESSED);
            pressed.map(|(v, _)| v.clone())
        };
        let view = view.filter(|v| {
            self.views
                .get(v)
                .is_some_and(|v| v.shown && v.tab.as_deref() == Some(tab))
        });
        self.close_lists(|t, _| t == tab);
        let (Some(view), Some(list)) = (view, list) else {
            tokio::spawn(async move { page.choose(n, None).await });
            return;
        };
        self.lists += 1;
        let id = format!("{}-{}", self.ctx.made, self.lists);
        let disabled = list.options.iter().map(|o| o.disabled == Some(true)).collect();
        if let Some(t) = self.tab_mut(tab) {
            t.list = Some(List {
                id: id.clone(),
                view: view.clone(),
                page,
                n,
                disabled,
            });
        }
        self.send(DaemonToHub::BrowserSelect {
            id,
            list: Some(list),
            tab: tab.into(),
            view,
        });
    }

    /// Closes the open lists that `which` (of the tab's ID and the list) takes, in the page and in the app.
    fn close_lists(&mut self, which: impl Fn(&str, &List) -> bool) {
        for t in &mut self.tabs {
            let id = &t.id;
            let Some(l) = t.list.take_if(|l| which(id, l)) else {
                continue;
            };
            if self.views.contains_key(&l.view) {
                (self.ctx.send)(DaemonToHub::BrowserSelect {
                    id: l.id.clone(),
                    list: None,
                    tab: t.id.clone(),
                    view: l.view.clone(),
                });
            }
            tokio::spawn(async move { l.page.choose(l.n, None).await });
        }
    }

    fn choose(&mut self, view: String, tab: &str, id: &str, selected: Option<Vec<Int>>) {
        let list = self
            .tab_mut(tab)
            .and_then(|t| t.list.take_if(|l| l.id == id && l.view == view));
        // Closed meanwhile.
        let Some(l) = list else { return };
        let choice = selected.map(|s| match s[..] {
            [n] => usize::try_from(n.0).ok().filter(|n| l.disabled.get(*n) == Some(&false)),
            _ => None,
        });
        let send = self.ctx.send.clone();
        tokio::spawn(async move {
            let chosen = l.page.choose(l.n, choice.flatten()).await;
            // Given up, or chosen.
            if choice.is_none() || (chosen && choice.flatten().is_some()) {
                return;
            }
            send(DaemonToHub::BrowserRefused {
                error: "それは選べませんでした。もう一度開いて選んでください。".into(),
                message: "browser.select.choose".into(),
                request_id: None,
                seq: None,
                view: Some(view),
            });
        });
    }

    // --- The tabs ---

    fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Adds an empty tab, after another or as the last.
    fn add_tab(&mut self, size: Size, after: Option<&str>) -> String {
        self.tab_ids += 1;
        // Not one that a gasho-daemon before used.
        let id = format!("{}-{}", self.ctx.made, self.tab_ids);
        let at = after.and_then(|a| self.tabs.iter().position(|t| t.id == a));
        let at = at.map_or(self.tabs.len(), |a| a + 1);
        self.tabs.insert(at, Tab::new(id.clone(), size));
        self.changed();
        id
    }

    /// Takes the tab out. Who showed it shows the one that takes its place.
    fn drop_tab(&mut self, id: &str) {
        let Some(at) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.close_lists(|t, _| t == id);
        self.agent_loses(id);
        self.tabs.remove(at);
        let next = self.tabs.get(at).or(self.tabs.last()).map(|t| t.id.clone());
        if self.last_tab.as_deref() == Some(id) {
            self.last_tab = next.clone();
        }
        let mut showed = Vec::new();
        for (view, v) in &mut self.views {
            v.marks.remove(id);
            if v.tab.as_deref() == Some(id) {
                v.tab = None;
                showed.push(view.clone());
            }
        }
        if let Some(next) = next {
            for view in showed {
                self.look(&view, &next);
                self.deliver(&view);
            }
        }
        self.changed();
    }

    fn close_tab(&mut self, id: &str) {
        let target = self.tab(id).and_then(|t| match &t.target {
            Some(target) => Some(target.id.clone()),
            None => t.made.clone(),
        });
        if let Some(target) = target {
            self.close_target(target);
        }
        self.drop_tab(id);
    }

    /// Tells the tab to go to `url` (address::to_open's), now or once it has a target.
    fn go(&mut self, id: &str, url: String) {
        let (epoch, tx) = (self.epoch, self.tx.clone());
        let Some(t) = self.tab_mut(id) else { return };
        t.trip += 1;
        t.error = None;
        t.put_back = false;
        t.loading = true;
        t.going = Some(url.clone());
        let trip = t.trip;
        let Some(target) = t.target.as_ref().filter(|t| t.ready) else {
            self.tend(id);
            return self.changed();
        };
        let (cdp, session, tab) = (target.cdp.clone(), target.session.clone(), id.to_string());
        tokio::spawn(async move {
            let answer = cdp
                .call_within(GO_WAIT, Some(&session), "Page.navigate", json!({ "url": url }))
                .await;
            let failed = match answer {
                Ok(v) => v["errorText"].as_str().filter(|e| !e.is_empty()).map(str::to_string),
                Err(_) => Some("FAILED".into()),
            };
            let _ = tx.send(Msg::Done(epoch, Done::Went { tab, trip, failed }));
        });
        self.changed();
    }

    fn tend_all(&mut self) {
        let ids: Vec<String> = self.tabs.iter().map(|t| t.id.clone()).collect();
        for id in ids {
            self.tend(&id);
        }
    }

    /// Gives the tab a target once somebody looks at it or operates it, or it is to go somewhere, and has its pictures
    /// taken while somebody looks.
    fn tend(&mut self, id: &str) {
        let watched = self.views.values().any(|v| v.shown && v.tab.as_deref() == Some(id));
        let led = self.agent.as_ref().is_some_and(|a| a.tab == id);
        let Some(cdp) = self.running.as_ref().map(|r| r.chromium.cdp.clone()) else {
            return;
        };
        let (epoch, tx) = (self.epoch, self.tx.clone());
        let Some(t) = self.tab_mut(id) else { return };
        if t.target.is_some() {
            return t.cast(watched);
        }
        if t.creating || !(watched || led || t.going.is_some()) {
            return;
        }
        t.creating = true;
        let tab = id.to_string();
        tokio::spawn(async move {
            let target = cdp
                .call(None, "Target.createTarget", json!({ "url": "about:blank" }))
                .await
                .and_then(|v| v["targetId"].as_str().map(str::to_string).ok_or_else(String::new));
            let _ = tx.send(Msg::Done(epoch, Done::Created { tab, target }));
        });
    }

    /// The tab has its target: it goes where it was told to, or back to where it was.
    fn take_target(&mut self, id: &str, target: String, session: String) {
        let Some(cdp) = self.running.as_ref().map(|r| r.chromium.cdp.clone()) else {
            return;
        };
        let Some(t) = self.tab_mut(id) else { return };
        t.take(cdp.clone(), target, session.clone());
        if t.going.is_none() && !t.at.is_empty() {
            t.going = Some(t.at.clone());
        }
        t.loading |= t.going.is_some();
        self.tend(id);
        let (epoch, tx, tab) = (self.epoch, self.tx.clone(), id.to_string());
        tokio::spawn(async move {
            tab::settled(&cdp, &session).await;
            let _ = tx.send(Msg::Done(epoch, Done::Settled { tab, session }));
        });
    }

    /// Closes a target that is no tab's any more; what is still told of it is not heard.
    fn close_target(&mut self, target: String) {
        if let Some(r) = &mut self.running {
            let close = json!({ "targetId": target });
            r.chromium.cdp.tell(None, "Target.closeTarget", close);
            r.others.insert(target);
        }
    }

    /// A page opened a window: it becomes a tab beside the page's.
    fn on_window(&mut self, opener: Option<&str>, target: String, session: String) {
        let from = opener.and_then(|o| self.tabs.iter().find(|t| t.target.as_ref().is_some_and(|t| t.id == o)));
        let from = from.or_else(|| self.agents_window());
        let from = from.map(|t| (t.id.clone(), t.size, t.touched.clone()));
        if self.tabs.len() >= TABS {
            self.close_target(target);
            if let Some((id, ..)) = from
                && let Some(t) = self.tab_mut(&id)
            {
                t.log(
                    gasho_protocol::BrowserConsoleEntryLevel::Warning,
                    &format!("タブは {TABS} までなので、ページが開こうとした窓を開きませんでした。"),
                    None,
                );
            }
            return;
        }
        let size = from.as_ref().map_or(Size::new(1280, 800, 1.0), |f| f.1);
        let id = self.add_tab(size, from.as_ref().map(|f| f.0.as_str()));
        if let Some(t) = self.tab_mut(&id) {
            t.loading = true;
        }
        if let Some((opener, ..)) = &from {
            self.agent_opens(opener, &id);
        }
        self.take_target(&id, target, session);
        // Who pressed the link looks at where it leads.
        if let Some((opener, _, Some((view, at)))) = from
            && at.elapsed() < PRESSED
            && self.views.get(&view).is_some_and(|v| v.tab == Some(opener))
        {
            self.look(&view, &id);
        }
    }

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Started(r) => self.on_started(r),
            Done::Created { tab, target } => {
                match target {
                    // The tab was closed meanwhile.
                    Ok(target) if self.tab(&tab).is_none() => {
                        self.unclaimed.remove(&target);
                        self.close_target(target);
                    }
                    Ok(target) => match self.unclaimed.remove(&target) {
                        Some(u) => self.take_target(&tab, target, u.session),
                        None => {
                            if let Some(t) = self.tab_mut(&tab) {
                                t.made = Some(target);
                            }
                        }
                    },
                    Err(_) => {
                        if let Some(t) = self.tab_mut(&tab) {
                            t.creating = false;
                            t.loading = false;
                            t.fail((Kind::Failed, "タブを開けませんでした。".into()));
                        }
                    }
                }
                // Whatever no tab asked for, a page opened.
                if !self.tabs.iter().any(|t| t.creating && t.made.is_none()) {
                    for (target, u) in std::mem::take(&mut self.unclaimed) {
                        self.on_window(None, target, u.session);
                        if let Some(p) = u.paused {
                            self.on_document(&p);
                        }
                    }
                }
                self.changed();
            }
            Done::Settled { tab, session } => {
                let target = self.tab_mut(&tab).and_then(|t| t.target.as_mut());
                let Some(target) = target.filter(|t| t.session == session) else {
                    return;
                };
                target.ready = true;
                if let Some(url) = self.tab(&tab).and_then(|t| t.going.clone()) {
                    self.go(&tab, url);
                }
            }
            Done::Went { tab, trip, failed } => {
                let Some(t) = self.tab_mut(&tab).filter(|t| t.trip == trip) else {
                    return;
                };
                // Without a failure, the document tells that it came.
                let Some(why) = failed else { return };
                let to = t.going.take();
                t.loading = false;
                // Stopped, or a download: it stays where it was. Else Chromium's page of the error comes at that address.
                if !why.contains("ERR_ABORTED") {
                    if let Some(to) = to {
                        t.at = to;
                    }
                    t.fail(address::why(&why));
                }
                self.changed();
            }
            Done::History { tab, back, forward } => {
                if let Some(t) = self.tab_mut(&tab) {
                    (t.back, t.forward) = (back, forward);
                    self.changed();
                }
            }
            Done::Measured {
                view,
                tab,
                frame,
                marks,
            } => {
                if let Some(v) = self.views.get_mut(&view) {
                    v.measuring = false;
                    self.send_picture(&view, &tab, &frame, Some(marks));
                    self.deliver(&view);
                }
            }
        }
    }

    // --- What Chromium tells ---

    fn on_event(&mut self, e: Event) {
        let p = &e.params;
        let text = |v: &Value| v.as_str().map(str::to_string);
        match e.method.as_str() {
            "Target.attachedToTarget" => {
                let (Some(target), Some(session)) = (text(&p["targetInfo"]["targetId"]), text(&p["sessionId"])) else {
                    return;
                };
                if self.running.as_ref().is_none_or(|r| r.others.contains(&target)) {
                    return;
                }
                let asked = self.tabs.iter().find(|t| t.made.as_ref() == Some(&target));
                if let Some(id) = asked.map(|t| t.id.clone()) {
                    return self.take_target(&id, target, session);
                }
                let opener = p["targetInfo"]["openerId"].as_str();
                if opener.is_none() && self.tabs.iter().any(|t| t.creating && t.made.is_none()) {
                    self.unclaimed.insert(target, Unclaimed { session, paused: None });
                } else {
                    self.on_window(opener, target, session);
                }
            }
            "Target.detachedFromTarget" => {
                let session = p["sessionId"].as_str();
                // The page closed itself.
                if let Some(id) = session.and_then(|s| self.of_session(s)) {
                    self.drop_tab(&id);
                }
            }
            "Fetch.requestPaused" if e.session.is_none() => self.on_document(p),
            method => {
                let Some(session) = e.session.as_deref() else { return };
                if method == "Page.javascriptDialogOpening" {
                    // At once, whoever it is of: the page waits for it.
                    let accept = matches!(p["type"].as_str(), Some("alert" | "beforeunload"));
                    if let Some(r) = &self.running {
                        let answer = json!({ "accept": accept });
                        let method = "Page.handleJavaScriptDialog";
                        r.chromium.cdp.tell(Some(session), method, answer);
                    }
                }
                if let Some(id) = self.of_session(session) {
                    self.on_page_event(&id, method, p);
                }
            }
        }
    }

    fn of_session(&self, session: &str) -> Option<String> {
        let of = |t: &&Tab| t.target.as_ref().is_some_and(|t| t.session == session);
        self.tabs.iter().find(of).map(|t| t.id.clone())
    }

    fn on_page_event(&mut self, id: &str, method: &str, p: &Value) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let Some(target) = &mut t.target else { return };
        // The outermost frame has the target's ID.
        let main = |v: &Value| v.as_str() == Some(target.id.as_str());
        match method {
            "Page.screencastFrame" => {
                t.tell("Page.screencastFrameAck", json!({ "sessionId": p["sessionId"] }));
                let (Some(data), m) = (p["data"].as_str(), &p["metadata"]) else {
                    return;
                };
                let Some((width, height)) = jpeg_size(data).filter(|_| t.casts()) else {
                    return;
                };
                let number = |k: &str| m[k].as_f64().unwrap_or_default();
                self.frames += 1;
                t.show(Frame {
                    n: self.frames,
                    data: data.to_string(),
                    width,
                    height,
                    css_width: number("deviceWidth"),
                    css_height: number("deviceHeight"),
                    scroll: (number("scrollOffsetX"), number("scrollOffsetY")),
                });
                let showing = self.views.iter().filter(|(_, v)| v.tab.as_deref() == Some(id));
                let showing: Vec<String> = showing.map(|(v, _)| v.clone()).collect();
                for v in showing {
                    self.deliver(&v);
                }
                return;
            }
            "Page.frameStartedLoading" if main(&p["frameId"]) => t.loading = true,
            "Page.frameStoppedLoading" if main(&p["frameId"]) => t.loading = false,
            "Page.frameNavigated" if main(&p["frame"]["id"]) => {
                t.arrived(&p["frame"]);
                let sites = t.sites();
                self.leave.moved(id, &sites);
                self.read_history(id);
                self.tend(id);
            }
            "Page.navigatedWithinDocument" if main(&p["frameId"]) => {
                let url = p["url"].as_str().filter(|u| address::is_web(u));
                if let Some(url) = url {
                    t.at = url.to_string();
                    t.going = None;
                }
                self.read_history(id);
            }
            "Network.requestWillBeSent" | "Network.loadingFinished" => return t.on_flight(method, p),
            "Network.loadingFailed" => {
                t.on_flight(method, p);
                if p["type"] == "Document"
                    && let (Some(loader), Some(why)) = (p["requestId"].as_str(), p["errorText"].as_str())
                {
                    t.failure = Some((loader.into(), why.into()));
                }
                return;
            }
            "Fetch.requestPaused" => return self.on_paused(id, p, false),
            // Before the window's target, which does not always say whose it is.
            "Page.frameRequestedNavigation" => {
                if matches!(p["disposition"].as_str(), Some("newTab" | "newWindow")) {
                    self.asks_window(id);
                }
                return;
            }
            "Inspector.targetCrashed" => {
                t.crashed = true;
                t.loading = false;
                t.latest = None;
                (target.world, target.recast) = (None, None);
                t.fail((Kind::Crashed, "ページが落ちました。読み直してください。".into()));
                self.close_lists(|t, _| t == id);
            }
            "Runtime.executionContextCreated" => {
                let c = &p["context"];
                let is_main = main(&c["auxData"]["frameId"]);
                t.on_world(c);
                let Some(target) = &mut t.target else { return };
                if c["name"] != WORLD || !is_main {
                    return;
                }
                target.world = c["id"].as_i64();
                let had = t.field.is_some();
                t.begins();
                if had {
                    self.send_field(None, id, None);
                }
            }
            "Runtime.executionContextsCleared" => {
                target.world = None;
                t.world_ends(None);
                return self.close_lists(|t, _| t == id);
            }
            "Runtime.executionContextDestroyed" => {
                let gone = p["executionContextId"].as_i64();
                if target.world == gone {
                    target.world = None;
                }
                if gone.is_some() {
                    t.world_ends(gone);
                }
                return self.close_lists(|t, l| t == id && Some(l.page.world) == gone);
            }
            "Runtime.bindingCalled" if p["name"] == TELL => {
                let mut told: Value = p["payload"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                if let Some(select) = told.get_mut("select").map(Value::take) {
                    let world = p["executionContextId"].as_i64().unwrap_or_default();
                    return self.on_list(id, world, select);
                }
                if let Some(title) = told["title"].as_str() {
                    t.set_title(title);
                } else {
                    let field = (told["editable"] == true).then(|| rect(&told["rect"]));
                    t.field = field.clone();
                    return self.send_field(None, id, field);
                }
            }
            "Runtime.consoleAPICalled" | "Runtime.exceptionThrown" | "Log.entryAdded" => t.on_console(method, p),
            "Page.javascriptDialogOpening" => {
                let said = p["message"].as_str().filter(|m| !m.is_empty());
                if let Some(said) = said {
                    let of = p["url"].as_str().and_then(address::site);
                    t.log_of(of, gasho_protocol::BrowserConsoleEntryLevel::Info, said, None);
                }
                return;
            }
            _ => return,
        }
        self.changed();
    }

    /// Reads whether the tab can go back and forward.
    fn read_history(&self, id: &str) {
        let (epoch, tx, tab) = (self.epoch, self.tx.clone(), id.to_string());
        let Some(t) = self.tab(id).and_then(|t| t.target.as_ref()) else {
            return;
        };
        let (cdp, session) = (t.cdp.clone(), t.session.clone());
        tokio::spawn(async move {
            let Some(h) = tab::history(&cdp, &session).await else {
                return;
            };
            let (back, forward) = (beside(&h, false).is_some(), beside(&h, true).is_some());
            let _ = tx.send(Msg::Done(epoch, Done::History { tab, back, forward }));
        });
    }

    // --- What the apps ask ---

    fn on_hub(&mut self, m: HubToDaemon) {
        use HubToDaemon as H;
        let Some(view) = super::view_of(&m).map(str::to_string) else {
            return;
        };
        if !self.views.contains_key(&view) {
            return;
        }
        if self.kept_from(&view, &m) {
            return;
        }
        if let H::BrowserInput { tab, .. } | H::BrowserNavigate { tab, .. } | H::BrowserHistory { tab, .. } = &m {
            self.person_drives(tab);
        }
        // Asked for while it rests: it starts again.
        let passive = matches!(
            m,
            H::BrowserClose { .. } | H::BrowserShow { shown: false, .. } | H::BrowserFrameAck { .. }
        );
        if matches!(self.status, Status::Resting) && !passive {
            self.begin();
        }
        match m {
            H::BrowserClose { .. } => {
                if let Some(tab) = self.views.shift_remove(&view).and_then(|v| v.tab) {
                    self.close_lists(|_, l| l.view == view);
                    self.hold_loses(Some(&view));
                    self.tend(&tab);
                }
            }
            H::BrowserShow { shown, .. } => {
                if let Some(v) = self.views.get_mut(&view) {
                    v.shown = shown;
                    v.again();
                }
                if !shown {
                    self.close_lists(|_, l| l.view == view);
                }
                self.take_size(&view);
                self.deliver(&view);
            }
            H::BrowserResize {
                height, scale, width, ..
            } => {
                if let Some(v) = self.views.get_mut(&view) {
                    v.size = Size::new(width.0, height.0, scale);
                    v.again();
                }
                self.take_size(&view);
                self.deliver(&view);
            }
            H::BrowserFrameAck { seq, .. } => {
                if let Some(v) = self.views.get_mut(&view) {
                    v.acked(seq.0);
                }
                self.deliver(&view);
            }
            H::BrowserRefused { message, .. } if message == "browser.select" => {
                self.close_lists(|_, l| l.view == view);
            }
            H::BrowserRefused { message, seq, .. } => {
                if message != "browser.frame" {
                    return log!("browser: the Gasho server refused a message of a view");
                }
                if let Some(v) = self.views.get_mut(&view) {
                    v.acked(seq.map_or(i64::MAX, |s| s.0));
                    if let Some(tab) = v.tab.clone() {
                        self.coarser(&tab);
                    }
                }
            }
            H::BrowserTabAdd { url, .. } => {
                let url = match url.map(|u| address::to_open(&u)).transpose() {
                    Ok(u) => u,
                    Err(e) => return self.refuse(&view, "browser.tab.add", &e),
                };
                if self.tabs.len() >= TABS {
                    let error = format!("1 つのセッションで開けるタブは {TABS} までです。");
                    return self.refuse(&view, "browser.tab.add", &error);
                }
                let size = self.views[&view].size;
                let id = self.add_tab(size, None);
                if let Some(url) = url {
                    self.go(&id, url);
                }
                self.look(&view, &id);
            }
            H::BrowserTabClose { tab, .. } => {
                self.close_tab(&tab);
            }
            H::BrowserTabSelect { tab, .. } => {
                if self.tab(&tab).is_none() {
                    return self.refuse(&view, "browser.tab.select", NO_TAB);
                }
                self.look(&view, &tab);
                self.deliver(&view);
            }
            H::BrowserNavigate { tab, url, .. } => match address::to_open(&url) {
                Err(e) => self.refuse(&view, "browser.navigate", &e),
                Ok(_) if self.tab(&tab).is_none() => self.refuse(&view, "browser.navigate", NO_TAB),
                Ok(url) => self.go(&tab, url),
            },
            H::BrowserHistory { action, tab, .. } => self.history(&view, &tab, action),
            H::BrowserSelectChoose { id, selected, tab, .. } => self.choose(view, &tab, &id, selected),
            H::BrowserInput { input, tab, .. } => {
                let down = BrowserInputAction::Down;
                if matches!(input, BrowserInput::Mouse { action, .. } if action == down) {
                    self.close_lists(|t, l| t == tab && l.view == view);
                }
                let pressed = matches!(
                    input,
                    BrowserInput::Mouse {
                        action: BrowserInputAction::Down | BrowserInputAction::Up,
                        ..
                    } | BrowserInput::Key { .. }
                );
                let idle = match &input {
                    BrowserInput::Mouse { action, .. } => *action != down,
                    BrowserInput::Unrecognized => true,
                    _ => false,
                };
                if let Some(t) = self.tab_mut(&tab) {
                    if !idle {
                        t.used = Some(Instant::now());
                    }
                    if pressed {
                        t.touched = Some((view, Instant::now()));
                    }
                    if let Some(target) = &t.target {
                        let _ = target.input.send(Step::Input(input));
                    }
                }
            }
            H::BrowserMarksSet { marks, tab, .. } => {
                if self.tab(&tab).is_none() {
                    return;
                }
                if let Some(v) = self.views.get_mut(&view) {
                    v.marks.insert(tab, marks);
                    v.again();
                }
                self.deliver(&view);
            }
            H::BrowserElementReveal { selector, tab, .. } => {
                if let Some(page) = self.tab(&tab).and_then(Tab::page) {
                    tokio::spawn(async move { page.reveal(&selector).await });
                }
            }
            H::BrowserElementGet {
                request_id, tab, x, y, ..
            } => {
                let send = self.ctx.send.clone();
                let read = self.tab(&tab).map(|t| (t.page(), address::told(&t.at)));
                tokio::spawn(async move {
                    let found = match read {
                        None => Err(NO_TAB.to_string()),
                        Some((None, _)) => Ok(None),
                        Some((Some(page), url)) => page.element(x, y, url).await,
                    };
                    let (element, error) = match found {
                        Ok(e) => (e, None),
                        Err(e) => (None, Some(e)),
                    };
                    send(DaemonToHub::BrowserElement {
                        element,
                        error,
                        request_id,
                        tab,
                        view,
                    });
                });
            }
            H::BrowserSelectionGet { request_id, tab, .. } => {
                let send = self.ctx.send.clone();
                let read = self.tab(&tab).map(Tab::page);
                tokio::spawn(async move {
                    let found = match read {
                        None => Err(NO_TAB.to_string()),
                        Some(None) => Ok((String::new(), false)),
                        Some(Some(page)) => page.selection().await,
                    };
                    let (text, truncated, error) = match found {
                        Ok((text, more)) => (text, more.then_some(true), None),
                        Err(e) => (String::new(), None, Some(e)),
                    };
                    send(DaemonToHub::BrowserSelection {
                        error,
                        request_id,
                        tab,
                        text,
                        truncated,
                        view,
                    });
                });
            }
            H::BrowserConsoleGet { request_id, tab, .. } => {
                let entries = self.tab(&tab).map(Tab::console);
                self.send(DaemonToHub::BrowserConsole {
                    error: entries.is_none().then(|| NO_TAB.into()),
                    entries: entries.unwrap_or_default(),
                    request_id,
                    tab,
                    view,
                });
            }
            H::BrowserDataClear { request_id, .. } => {
                let runs = matches!(self.status, Status::Ready | Status::Starting);
                self.stop();
                let wiped = self.wipe(view, request_id);
                if runs {
                    self.start(Some(wiped));
                }
            }
            H::BrowserInstall { .. } => self.install(),
            H::BrowserControl { to, .. } => self.control(view, to),
            _ => {}
        }
    }

    fn history(&mut self, view: &str, tab: &str, action: HubToDaemonAction) {
        let Some(t) = self.tab_mut(tab) else {
            return self.refuse(view, "browser.history", NO_TAB);
        };
        match action {
            HubToDaemonAction::Reload => {
                // Of a page that failed, Chromium would read its own page of the error again.
                if t.error.is_some() || !t.ready() {
                    let url = t.address().to_string();
                    if !url.is_empty() {
                        self.go(tab, url);
                    }
                } else {
                    t.tell("Page.reload", json!({}));
                }
            }
            HubToDaemonAction::Stop => {
                t.tell("Page.stopLoading", json!({}));
                if let Some(p) = t.paused.take() {
                    self.leave.withdraw(&p.question);
                }
                let Some(t) = self.tab_mut(tab) else { return };
                if !t.ready() {
                    (t.going, t.loading) = (None, false);
                }
                self.changed();
            }
            HubToDaemonAction::Back | HubToDaemonAction::Forward => {
                let Some(t) = &t.target else { return };
                let (cdp, session) = (t.cdp.clone(), t.session.clone());
                tokio::spawn(async move {
                    let history = tab::history(&cdp, &session).await;
                    let forward = action == HubToDaemonAction::Forward;
                    if let Some(id) = history.and_then(|h| beside(&h, forward)) {
                        let to = json!({ "entryId": id });
                        cdp.tell(Some(&session), "Page.navigateToHistoryEntry", to);
                    }
                });
            }
            HubToDaemonAction::Unrecognized => {}
        }
    }
}

/// The nearest entry of a tab's history before or after the one it shows that is of a page it may show.
fn beside(history: &Value, forward: bool) -> Option<i64> {
    let at = usize::try_from(history["currentIndex"].as_i64()?).ok()?;
    let entries = history["entries"].as_array()?;
    let web = |e: &&Value| e["url"].as_str().is_some_and(address::is_web);
    let found = if forward {
        entries.iter().skip(at + 1).find(web)
    } else {
        entries.iter().take(at).rfind(web)
    };
    found?["id"].as_i64()
}

async fn next(events: &mut Option<mpsc::UnboundedReceiver<Event>>) -> Option<Event> {
    match events {
        Some(e) => e.recv().await,
        None => std::future::pending().await,
    }
}

impl Running {
    /// Ends it, then lets go of the data folder.
    async fn end(self) {
        self.chromium.end().await;
    }
}

/// Starts Chromium in the session's folder and has it tell of every page.
async fn launch(ctx: &Arc<Ctx>, folder: &Path, hold: OwnedMutexGuard<()>) -> Result<Box<Started>, NotStarted> {
    let finding = ctx.clone();
    let program = tokio::task::spawn_blocking(move || (finding.source.find)(&finding.dir.join("chromium")))
        .await
        .ok()
        .flatten()
        .ok_or(NotStarted::Missing)?;
    let started = process::start(&program, &folder.join("data"), &ctx.dir.join("shim"), &ctx.env).await;
    let (chromium, events) = started.map_err(NotStarted::Failed)?;
    let running = Running {
        chromium,
        others: HashSet::new(),
        holds: false,
        _hold: hold,
    };
    let cdp = running.chromium.cdp.clone();
    let failed = |e: String| NotStarted::Failed(format!("Chromium を起動できませんでした：{e}"));
    let targets = cdp.call(None, "Target.getTargets", json!({})).await.map_err(failed)?;
    let others = targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["targetId"].as_str().map(str::to_string))
        .collect();
    let pages =
        json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": [{ "type": "page" }] });
    for (method, params) in [
        ("Browser.setDownloadBehavior", json!({ "behavior": "deny" })),
        ("Target.setAutoAttach", pages),
    ] {
        cdp.call(None, method, params).await.map_err(failed)?;
    }
    Ok(Box::new(Started {
        running: Running { others, ..running },
        events,
    }))
}

/// Removes a folder; one that is not there is fine. What a process that just ended still wrote is waited for.
async fn remove(dir: &Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for _ in 0..20 {
        let d = dir.to_path_buf();
        last = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(d))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
        match &last {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.exists() => return Ok(()),
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            Ok(()) => return Ok(()),
        }
    }
    last
}
