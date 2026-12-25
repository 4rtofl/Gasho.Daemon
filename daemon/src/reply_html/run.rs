// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML of one session as it is drawn: a Chromium of its own, never the one of the session's browser, and the views
// on it, all held by one task. Each view has a context of its own in that Chromium (its cookies and what its pages keep
// go with it) and an address of its own that nobody can guess; each page that was looked at has a window there, which
// goes on while another is looked at. What the apps ask, what Chromium tells, and what comes of anything that takes
// time arrive here as messages, so nothing here waits: a page that hangs holds up nobody.
//
// In a card a page does not scroll: the app tells what of it is seen, and the page is held so that the window shows
// that much. The window is as tall as what is seen (never as the page), since a press outside of it would not reach the
// page. Coordinates are those of the page there, and those of the window in a panel (Gasho.Hub's docs/reply-html.md).
//
// Nothing of what a page shows or asks for, nor what is typed, is logged.
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use gasho_protocol::{
    BrowserInput, BrowserInputAction as Action, BrowserRect, BrowserSelectList, DaemonToHub, DaemonToHubMime,
    DaemonToHubStatus, HtmlBlockedKind, HtmlEndReason as Reason, HtmlPage, HtmlPageError, HtmlPageErrorKind, HtmlPlace,
    HtmlRange, HtmlTheme, HubToDaemon, Int,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::blocked::{self, Blocked};
use super::store::{self, Bundle};
use super::text::{WHY, one_line};
use super::{Ctx, wall};
use crate::browser::cdp::{Cdp, Event};
use crate::browser::input::{self, Step};
use crate::browser::page::{Page as Read, SCRIPT, TELL, WORLD, rect};
use crate::browser::process::{self, Chromium, FINENESS};
use crate::browser::tab::{LEVELS, settled};
use crate::browser::view::{Size, UNACKED, jpeg_size};
use crate::log;

const PAGE: &str = include_str!("page.js");
const MAIN: &str = include_str!("main.js");
/// The function that main.js tells with.
const SAY: &str = "gashoPage";

/// How long changes of the state are gathered.
const STATE_GATHER: Duration = Duration::from_millis(50);
/// Pictures wait while this much waits to be written to the Gasho server: the conversations and terminals go first.
const PENDING_LIMIT: usize = 512 * 1024;
const PENDING_CHECK: Duration = Duration::from_millis(100);
/// The most base64 characters of a picture that the Gasho server passes on.
const PICTURE_LIMIT: usize = 4 * 1024 * 1024;
/// Thirty pictures a second.
const PICTURE: Duration = Duration::from_millis(33);
/// How long the first picture may take before they are begun again; twice as long each time.
const RECAST: Duration = Duration::from_millis(500);
/// How often a page is told to an app to have been kept from more.
const BLOCKED: Duration = Duration::from_secs(1);
/// How long what a page does counts as the person's doing after an input.
const ACTED: Duration = Duration::from_secs(1);
/// How tall a page is shown in a card.
const TALLEST: f64 = 20_000.0;
/// How often each page is asked whether it still answers, and how long it may take to.
const PING: Duration = Duration::from_secs(5);
const PONG: Duration = Duration::from_secs(15);
/// How long Chromium goes on without a view: one that is opened next finds it there.
const LINGER: Duration = Duration::from_secs(5);
/// The most bytes of a part of a source.
const PART: usize = 256 * 1024;
/// How often a page may leave its own address before it is given up.
const STRAYS: u32 = 3;

const OLD: &str = "HTML を描く Chromium が古いため、開けません（外への通信を止めきれません）。Chrome か Chromium を新しくしてください。";
const NO_PAGE: &str = "このページはありません。";
const NO_SESSION: &str = "セッションが終わりました。";
const FAILED: &str = "ページを表示できませんでした。読み直してください。";
const HUNG: &str = "ページが応答していません。読み直してください。";
const CRASHED: &str = "ページが落ちました。読み直してください。";
const TOO_LARGE: &str = "ページが大きすぎます（1 ページ 10MB まで）。";

/// Where and how large a view is drawn (HtmlLayout).
#[derive(Clone, Debug)]
pub struct Layout {
    pub n: i64,
    pub card: bool,
    pub size: Size,
    /// In a card, what is seen: from where, and how much.
    pub range: Option<(f64, f64)>,
}

impl Layout {
    pub fn new(n: Int, place: HtmlPlace, width: Int, height: Int, scale: f64, range: Option<HtmlRange>) -> Layout {
        Layout {
            n: n.0,
            card: place != HtmlPlace::Panel,
            size: Size::new(width.0, height.0, scale),
            range: range.and_then(range_of),
        }
    }
}

fn range_of(r: HtmlRange) -> Option<(f64, f64)> {
    let there = r.top.is_finite() && r.height.is_finite() && r.height >= 1.0;
    there.then(|| (r.top.max(0.0), r.height.min(4096.0)))
}

pub struct Open {
    pub view: String,
    /// The number of its place (Ctx::take).
    pub seat: u64,
    pub bundle: Arc<Bundle>,
    pub page: Option<String>,
    pub layout: Layout,
    pub theme: HtmlTheme,
}

pub enum Msg {
    Open(Box<Open>),
    /// A message of a view, or a refusal of the Gasho server about one.
    Hub(Box<HubToDaemon>),
    /// The connection to the Gasho server ended: with it, every view.
    Unwatched,
    /// The view gave its place to another.
    Idle(String),
    /// The end of this task and its Chromium. `over`: the session is gone.
    End {
        over: bool,
        done: oneshot::Sender<()>,
    },
    /// What came of what this Chromium (counted) was asked.
    Done(u64, Done),
}

pub enum Done {
    Started(Result<Box<Started>, NotStarted>),
    Context {
        view: String,
        made: Result<String, String>,
    },
    Target {
        view: String,
        page: usize,
        making: u64,
        made: Result<String, String>,
    },
    /// The first document of a window answered: it may be told to go.
    Settled {
        session: String,
    },
    Pong {
        session: String,
        answers: bool,
    },
    /// Whether what is seen of a page changed from the last picture sent to the picture `n`.
    Compared {
        view: String,
        n: u64,
        changed: bool,
    },
}

pub struct Started {
    chromium: Chromium,
    events: mpsc::UnboundedReceiver<Event>,
    /// The windows it was started with.
    others: HashSet<String>,
}

pub enum NotStarted {
    Missing,
    Failed(String),
}

/// A picture as Chromium gave it: a JPEG in base64, of the whole window.
struct Raw {
    n: u64,
    data: String,
    width: i64,
    height: i64,
    css: (f64, f64),
    /// How far the page was scrolled.
    top: f64,
}

/// The last picture that an app was sent.
struct Sent {
    page: usize,
    layout: i64,
    raw: Arc<Raw>,
}

struct List {
    id: String,
    page: Read,
    n: i64,
    disabled: Vec<bool>,
}

/// Chromium's side of a page.
struct Live {
    target: String,
    session: String,
    input: mpsc::UnboundedSender<Step>,
    /// It was told to go to the page.
    went: bool,
    world: Option<i64>,
    window: Option<(i64, i64)>,
    /// Where it is held; None: it scrolls.
    held: Option<f64>,
    cast: Option<(Size, usize)>,
    recast: Option<Instant>,
    recasts: u32,
    pinged: bool,
}

struct Page {
    live: Option<Live>,
    /// Its window was asked for: counted, so that the answer to an earlier time is known.
    making: Option<u64>,
    /// The window that Chromium made for it and has not told of yet.
    made: Option<String>,
    /// Its document is asked for by gasho-daemon: any other is a page's wish to go elsewhere.
    going: bool,
    loading: bool,
    strays: u32,
    /// The height of the whole page, and that in the last card it was in.
    height: Option<f64>,
    error: Option<HtmlPageError>,
    blocked: Blocked,
    /// When more was last told, and when to tell again.
    blocked_told: Option<Instant>,
    blocked_due: Option<Instant>,
    /// The frames in it, by Chromium's names.
    frames: HashSet<String>,
    level: usize,
    raw: Option<Arc<Raw>>,
    focus: Value,
    list: Option<List>,
    /// When it was last looked at, and whether anything was typed or pressed in it.
    seen: Instant,
    used: bool,
}

impl Page {
    fn new() -> Page {
        Page {
            live: None,
            making: None,
            made: None,
            going: false,
            loading: true,
            strays: 0,
            height: None,
            error: None,
            blocked: Blocked::default(),
            blocked_told: None,
            blocked_due: None,
            frames: HashSet::new(),
            level: 0,
            raw: None,
            focus: Value::Null,
            list: None,
            seen: Instant::now(),
            used: false,
        }
    }

    fn fail(&mut self, kind: HtmlPageErrorKind, text: &str) {
        self.loading = false;
        self.error = Some(HtmlPageError {
            kind,
            text: one_line(text, WHY),
        });
    }

    fn read(&self, cdp: &Arc<Cdp>) -> Option<Read> {
        let l = self.live.as_ref()?;
        Some(Read {
            cdp: cdp.clone(),
            session: l.session.clone(),
            world: l.world?,
        })
    }
}

struct View {
    seat: u64,
    bundle: Arc<Bundle>,
    /// Its pages' host.
    host: String,
    layout: Layout,
    /// In a card, the height of the window: that of the layout, and of the most that was seen since.
    tall: i64,
    shown: bool,
    theme: HtmlTheme,
    page: usize,
    pages: Vec<Page>,
    context: Option<String>,
    asked: bool,
    /// The page that the last html.state named: the app drops a picture of another.
    told: Option<usize>,
    seq: i64,
    unacked: VecDeque<i64>,
    /// A picture is sent though nothing changed.
    again: bool,
    sent: Option<Sent>,
    sent_at: Option<Instant>,
    comparing: bool,
    hidden: Option<Instant>,
    /// The last input, and what it may still bring about.
    input: Option<Instant>,
    may_reveal: bool,
    may_link: bool,
    /// The part of the page to be shown once it is there: a link named it.
    named: Option<String>,
}

impl View {
    fn visible(&self) -> bool {
        self.shown && (!self.layout.card || self.layout.range.is_some())
    }

    fn acted(&self) -> bool {
        self.input.is_some_and(|t| t.elapsed() < ACTED)
    }

    /// What is seen of a card's page: from where to where.
    fn seen(&self) -> Option<(f64, f64)> {
        let (top, height) = self.layout.range?;
        let whole = self.pages[self.page].height?.min(TALLEST);
        let end = (top + height).min(whole);
        (end > top).then_some((top, end))
    }

    /// Takes what is seen, which may need a taller window.
    fn take_range(&mut self, range: Option<(f64, f64)>) {
        self.layout.range = range;
        if let Some((_, height)) = range {
            self.tall = self.tall.max(height.ceil() as i64).min(4096);
        }
    }

    fn window(&self) -> Size {
        let height = if self.layout.card {
            self.tall
        } else {
            self.layout.size.height
        };
        Size {
            height,
            ..self.layout.size
        }
    }

    fn told_blocked(&self, id: &str, page: usize) -> DaemonToHub {
        let b = &self.pages[page].blocked;
        DaemonToHub::HtmlBlocked {
            count: Int(b.count() as i64),
            page: self.bundle.pages[page].id.clone(),
            targets: b.targets(),
            view: id.to_string(),
        }
    }
}

pub struct Run {
    ctx: Arc<Ctx>,
    tx: mpsc::UnboundedSender<Msg>,
    rx: mpsc::UnboundedReceiver<Msg>,
    /// Counts the Chromiums: what is told of one before is late.
    epoch: u64,
    /// Chromium's data folder: made for each start, and gone with it.
    data: Option<PathBuf>,
    /// The end of the ones before, and of their data.
    ending: Option<tokio::task::JoinHandle<()>>,
    starting: bool,
    chromium: Option<Chromium>,
    events: Option<mpsc::UnboundedReceiver<Event>>,
    others: HashSet<String>,
    views: IndexMap<String, View>,
    /// Windows that came before the answer to who asked for them.
    unclaimed: HashMap<String, String>,
    /// The sessions of the frames and workers in the pages, by the session of the page.
    inner: HashMap<String, String>,
    makings: u64,
    raws: u64,
    lists: u64,
    state_due: Option<Instant>,
    frames_due: Option<Instant>,
    ping_due: Option<Instant>,
    unwatched: Option<Instant>,
}

impl Run {
    pub fn new(ctx: Arc<Ctx>, tx: mpsc::UnboundedSender<Msg>, rx: mpsc::UnboundedReceiver<Msg>) -> Run {
        Run {
            ctx,
            tx,
            rx,
            epoch: 0,
            data: None,
            ending: None,
            starting: false,
            chromium: None,
            events: None,
            others: HashSet::new(),
            views: IndexMap::new(),
            unclaimed: HashMap::new(),
            inner: HashMap::new(),
            makings: 0,
            raws: 0,
            lists: 0,
            state_due: None,
            frames_due: None,
            ping_due: None,
            unwatched: None,
        }
    }

    pub async fn run(mut self) {
        loop {
            let due = self.due();
            tokio::select! {
                m = self.rx.recv() => match m {
                    Some(Msg::End { over, done }) => {
                        if over {
                            self.close_all(Reason::NoSession, NO_SESSION);
                        }
                        self.stop();
                        if let Some(ending) = self.ending.take() {
                            let _ = ending.await;
                        }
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
            self.on_time(Instant::now());
        }
    }

    fn due(&self) -> Option<Instant> {
        let pages = self.views.values().flat_map(|v| &v.pages);
        let pages = pages.flat_map(|p| [p.blocked_due, p.live.as_ref().and_then(|l| l.recast)]);
        let idle = self
            .views
            .values()
            .filter_map(|v| self.ctx.idle_at(v.hidden?, is_used(v)));
        let own = [
            self.state_due,
            self.frames_due,
            self.ping_due,
            self.unwatched.map(|t| t + LINGER),
        ];
        pages.chain(own).flatten().chain(idle).min()
    }

    fn on_time(&mut self, now: Instant) {
        let is_due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
        let idle = |v: &View| is_due(v.hidden.and_then(|h| self.ctx.idle_at(h, is_used(v))));
        let idle: Vec<String> = self
            .views
            .iter()
            .filter(|(_, v)| idle(v))
            .map(|(id, _)| id.clone())
            .collect();
        for id in idle {
            self.end_view(&id, Reason::Idle, IDLE);
        }
        if is_due(self.state_due) {
            self.send_states();
        }
        for (id, v) in &mut self.views {
            for n in 0..v.pages.len() {
                if is_due(v.pages[n].blocked_due) {
                    v.pages[n].blocked_due = None;
                    v.pages[n].blocked_told = Some(now);
                    (self.ctx.send)(v.told_blocked(id, n));
                }
            }
            let window = v.window();
            if let Some(l) = v.pages[v.page].live.as_mut().filter(|l| is_due(l.recast)) {
                l.recasts += 1;
                self.chromium.iter().for_each(|c| start_cast(&c.cdp, l, window, true));
            }
        }
        if is_due(self.frames_due) {
            self.frames_due = None;
            let views: Vec<String> = self.views.keys().cloned().collect();
            for v in views {
                self.deliver(&v);
            }
        }
        if is_due(self.ping_due) {
            self.ping();
        }
        if self.views.is_empty() {
            let since = *self.unwatched.get_or_insert(now);
            if since + LINGER <= now || (self.chromium.is_none() && !self.starting) {
                self.unwatched = None;
                if self.chromium.is_some() || self.starting {
                    self.stop();
                }
            }
        } else {
            self.unwatched = None;
        }
    }

    fn send(&self, m: DaemonToHub) {
        (self.ctx.send)(m);
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Open(o) => self.open(*o),
            Msg::Hub(m) => self.on_hub(*m),
            Msg::Unwatched => {
                let views: Vec<String> = self.views.keys().cloned().collect();
                for v in views {
                    self.drop_view(&v);
                }
            }
            Msg::Idle(view) => self.end_view(&view, Reason::Idle, IDLE),
            Msg::End { .. } => {}
            Msg::Done(epoch, done) => {
                if epoch == self.epoch {
                    self.on_done(done);
                } else if let Done::Started(Ok(s)) = done {
                    tokio::spawn(s.chromium.end());
                }
            }
        }
    }

    // --- Chromium ---

    fn start(&mut self) {
        if self.starting || self.chromium.is_some() {
            return;
        }
        self.starting = true;
        self.epoch += 1;
        let data = self.ctx.dir.join("chromium").join(crate::browser::unique());
        self.data = Some(data.clone());
        let (ctx, tx, epoch) = (self.ctx.clone(), self.tx.clone(), self.epoch);
        tokio::spawn(async move {
            let started = launch(&ctx, &data).await;
            // Nobody waits for it any more.
            if let Err(e) = tx.send(Msg::Done(epoch, Done::Started(started)))
                && let Msg::Done(_, Done::Started(Ok(s))) = e.0
            {
                s.chromium.end().await;
            }
        });
    }

    /// Lets go of Chromium, or of its start. What runs ends beside, and its data goes with it.
    fn stop(&mut self) {
        self.epoch += 1;
        self.starting = false;
        self.events = None;
        self.unclaimed.clear();
        self.inner.clear();
        self.ping_due = None;
        for v in self.views.values_mut() {
            (v.context, v.asked, v.comparing) = (None, false, false);
            for p in &mut v.pages {
                (p.live, p.making, p.made, p.raw, p.list) = (None, None, None, None, None);
            }
        }
        let (chromium, data) = (self.chromium.take(), self.data.take());
        if chromium.is_none() && data.is_none() {
            return;
        }
        let before = self.ending.take();
        self.ending = Some(tokio::spawn(async move {
            if let Some(c) = chromium {
                c.end().await;
            }
            if let Some(d) = data {
                remove(&d).await;
            }
            if let Some(b) = before {
                let _ = b.await;
            }
        }));
    }

    /// Chromium ended by itself.
    fn lost(&mut self) {
        log!("reply html: a session's Chromium ended by itself");
        self.close_all(Reason::Failed, "HTML を描く Chromium が途中で終わりました。");
        self.stop();
    }

    fn cdp(&self) -> Option<Arc<Cdp>> {
        self.chromium.as_ref().map(|c| c.cdp.clone())
    }

    /// Does `f` beside, and tells this task what came of it.
    fn beside(&self, f: impl Future<Output = Done> + Send + 'static) {
        let (tx, epoch) = (self.tx.clone(), self.epoch);
        tokio::spawn(async move {
            let _ = tx.send(Msg::Done(epoch, f.await));
        });
    }

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Started(Ok(s)) => {
                self.starting = false;
                self.chromium = Some(s.chromium);
                self.events = Some(s.events);
                self.others = s.others;
                self.ping_due = Some(Instant::now() + PING);
                let views: Vec<String> = self.views.keys().cloned().collect();
                for v in views {
                    self.tend(&v);
                }
                self.changed();
            }
            Done::Started(Err(e)) => {
                let (reason, why) = match e {
                    NotStarted::Missing => (Reason::Missing, self.ctx.missing()),
                    NotStarted::Failed(why) => {
                        log!("reply html: a session's Chromium did not start");
                        (Reason::Failed, why)
                    }
                };
                self.close_all(reason, &why);
                self.stop();
            }
            Done::Context { view, made } => {
                let Some(v) = self.views.get_mut(&view) else {
                    // Closed meanwhile.
                    if let (Ok(context), Some(cdp)) = (made, self.cdp()) {
                        cdp.tell(
                            None,
                            "Target.disposeBrowserContext",
                            json!({ "browserContextId": context }),
                        );
                    }
                    return;
                };
                match made {
                    Ok(context) => {
                        v.context = Some(context);
                        self.tend(&view);
                    }
                    Err(e) => self.end_view(&view, Reason::Failed, &format!("HTML を開けませんでした：{e}")),
                }
            }
            Done::Target {
                view,
                page,
                making,
                made,
            } => {
                let p = self.views.get_mut(&view).map(|v| &mut v.pages[page]);
                let wanted = p.filter(|p| p.making == Some(making));
                match (wanted, made) {
                    (Some(p), Ok(target)) => match self.unclaimed.remove(&target) {
                        Some(session) => self.take(&view, page, target, session),
                        None => p.made = Some(target),
                    },
                    (Some(p), Err(e)) => {
                        p.making = None;
                        p.fail(HtmlPageErrorKind::Failed, &e);
                        self.changed();
                    }
                    (None, Ok(target)) => self.close_target(&target),
                    (None, Err(_)) => {}
                }
                self.close_strangers();
            }
            Done::Settled { session } => self.go(&session),
            Done::Pong { session, answers } => {
                let Some((view, n)) = self.page_of(&session) else {
                    return;
                };
                let Some(p) = self.views.get_mut(&view).map(|v| &mut v.pages[n]) else {
                    return;
                };
                if answers {
                    if let Some(l) = &mut p.live {
                        l.pinged = false;
                    }
                    return;
                }
                // It would go on computing for nobody.
                p.fail(HtmlPageErrorKind::Hung, HUNG);
                self.let_go(&view, n);
                self.changed();
            }
            Done::Compared { view, n, changed } => {
                let Some(v) = self.views.get_mut(&view) else { return };
                v.comparing = false;
                let raw = v.pages[v.page].raw.clone().filter(|r| r.n == n);
                match (changed, raw) {
                    // The newest goes, though another came meanwhile: of a page that never stands still, one always has.
                    (true, _) => {
                        v.again = true;
                        self.deliver(&view);
                    }
                    (false, Some(raw)) => {
                        // What is seen is what was sent.
                        if let Some(s) = &mut v.sent {
                            s.raw = Arc::new(Raw {
                                top: raw.top,
                                data: raw.data.clone(),
                                ..*raw
                            });
                        }
                    }
                    (false, None) => self.deliver(&view),
                }
            }
        }
    }

    fn close_target(&self, target: &str) {
        if let Some(cdp) = self.cdp() {
            cdp.tell(None, "Target.closeTarget", json!({ "targetId": target }));
        }
    }

    /// Closes the windows that the pages opened, once no window that was asked for is on its way.
    fn close_strangers(&mut self) {
        let waits = |p: &Page| p.making.is_some() && p.made.is_none() && p.live.is_none();
        if self.views.values().any(|v| v.pages.iter().any(waits)) {
            return;
        }
        for (target, session) in std::mem::take(&mut self.unclaimed) {
            self.close_target(&target);
            // It waits to be told to run, and the page that opened it with it. Told so after the end, nothing of it runs.
            if let Some(cdp) = self.cdp() {
                cdp.tell(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}));
            }
        }
    }

    /// Asks each page whether it still answers.
    fn ping(&mut self) {
        self.ping_due = Some(Instant::now() + PING);
        let Some(cdp) = self.cdp() else {
            self.ping_due = None;
            return;
        };
        let mut asked = Vec::new();
        let pages = self.views.values_mut().flat_map(|v| &mut v.pages);
        for l in pages.filter_map(|p| p.live.as_mut()) {
            if l.went && !std::mem::replace(&mut l.pinged, true) {
                asked.push(l.session.clone());
            }
        }
        for session in asked {
            let cdp = cdp.clone();
            self.beside(async move {
                let ask = json!({ "expression": "1" });
                let r = cdp.call_within(PONG, Some(&session), "Runtime.evaluate", ask).await;
                // It answers, though with a refusal: a document takes the place of another.
                let answers = r.is_ok() || !silent(&cdp, &session).await;
                Done::Pong { session, answers }
            });
        }
    }

    // --- The state ---

    /// The state is sent soon, with what else changes meanwhile.
    fn changed(&mut self) {
        self.state_due.get_or_insert_with(|| Instant::now() + STATE_GATHER);
    }

    fn send_states(&mut self) {
        self.state_due = None;
        let ready = self.chromium.is_some();
        for (id, v) in &mut self.views {
            v.told = Some(v.page);
            let yes = |b: bool| b.then_some(true);
            let pages = v.bundle.pages.iter().zip(&v.pages).map(|(b, p)| HtmlPage {
                cut: yes(p.height.is_some_and(|h| h > TALLEST)),
                error: p.error.clone(),
                file: v.bundle.is_folder().then(|| one_line(&b.file, super::text::NAME)),
                height: p.height.map(|h| h.min(TALLEST)),
                id: b.id.clone(),
                // The one that is shown is on its way before it has a window.
                loading: yes(p.loading && (p.live.is_some() || b.id == v.bundle.pages[v.page].id)),
                themed: yes(b.themed()),
                title: b.title.clone(),
            });
            (self.ctx.send)(DaemonToHub::HtmlState {
                page: v.bundle.pages[v.page].id.clone(),
                pages: pages.collect(),
                path: v.bundle.path.clone(),
                status: if ready {
                    DaemonToHubStatus::Ready
                } else {
                    DaemonToHubStatus::Starting
                },
                view: id.clone(),
            });
        }
    }

    // --- The views ---

    fn open(&mut self, o: Open) {
        // One of this name that nobody closed.
        self.drop_view(&o.view);
        let page = o.page.and_then(|id| o.bundle.pages.iter().position(|p| p.id == id));
        let mut v = View {
            seat: o.seat,
            host: format!("{}.invalid", crate::browser::secret()),
            tall: o.layout.size.height,
            shown: true,
            theme: o.theme,
            page: page.unwrap_or(0),
            pages: o.bundle.pages.iter().map(|_| Page::new()).collect(),
            context: None,
            asked: false,
            told: None,
            seq: 0,
            unacked: VecDeque::new(),
            again: true,
            sent: None,
            sent_at: None,
            comparing: false,
            hidden: None,
            input: None,
            may_reveal: false,
            may_link: false,
            named: None,
            layout: o.layout,
            bundle: o.bundle,
        };
        v.take_range(v.layout.range);
        self.send(DaemonToHub::HtmlOpened {
            error: None,
            reason: None,
            view: o.view.clone(),
        });
        self.views.insert(o.view.clone(), v);
        self.seat(&o.view);
        self.send_states();
        self.start();
        self.tend(&o.view);
    }

    /// Tells the others whether the view is in use, so that one that is not may give its place.
    fn seat(&mut self, view: &str) {
        let Some(v) = self.views.get_mut(view) else { return };
        if v.visible() {
            v.hidden = None;
        } else {
            v.hidden.get_or_insert_with(Instant::now);
        }
        self.ctx.seat(view, v.seat, v.hidden, is_used(v));
    }

    fn close_all(&mut self, reason: Reason, why: &str) {
        let views: Vec<String> = self.views.keys().cloned().collect();
        for v in views {
            self.end_view(&v, reason, why);
        }
    }

    fn end_view(&mut self, view: &str, reason: Reason, why: &str) {
        if self.drop_view(view) {
            self.send(DaemonToHub::HtmlClosed {
                error: one_line(why, WHY),
                reason,
                view: view.to_string(),
            });
        }
    }

    /// The view goes, with its pages and all they kept.
    fn drop_view(&mut self, view: &str) -> bool {
        let Some(v) = self.views.shift_remove(view) else {
            return false;
        };
        self.ctx.leave(view, v.seat);
        if let (Some(context), Some(cdp)) = (&v.context, self.cdp()) {
            for l in v.pages.iter().filter_map(|p| p.live.as_ref()) {
                self.inner.retain(|_, of| *of != l.session);
                // A page that computes without end would hold up its own end.
                cdp.tell(Some(&l.session), "Runtime.terminateExecution", json!({}));
            }
            cdp.tell(
                None,
                "Target.disposeBrowserContext",
                json!({ "browserContextId": context }),
            );
        }
        true
    }

    /// Has the page that the view shows be there, and as the view has it.
    fn tend(&mut self, view: &str) {
        let Some(cdp) = self.cdp() else { return };
        let Some(v) = self.views.get_mut(view) else { return };
        let Some(context) = v.context.clone() else {
            if !std::mem::replace(&mut v.asked, true) {
                let view = view.to_string();
                self.beside(async move {
                    let made = new_context(&cdp).await;
                    Done::Context { view, made }
                });
            }
            return;
        };
        let n = v.page;
        v.pages[n].seen = Instant::now();
        if v.pages[n].error.is_some() {
            return;
        }
        if v.pages[n].live.is_none() {
            if v.pages[n].making.is_some() {
                return;
            }
            if v.bundle.size(&v.bundle.pages[n].file).is_some_and(|s| s > store::PAGE) {
                v.pages[n].fail(HtmlPageErrorKind::TooLarge, TOO_LARGE);
                return self.changed();
            }
            self.makings += 1;
            let (view, making) = (view.to_string(), self.makings);
            v.pages[n].making = Some(making);
            self.spare(&view);
            self.beside(async move {
                let ask = json!({ "url": "about:blank", "browserContextId": context });
                let made = cdp.call(None, "Target.createTarget", ask).await;
                let made = made.map(|r| r["targetId"].as_str().unwrap_or_default().to_string());
                Done::Target {
                    view,
                    page: n,
                    making,
                    made,
                }
            });
            return;
        }
        // The others are not looked at.
        for (i, p) in v.pages.iter_mut().enumerate() {
            if let Some(l) = p.live.as_mut().filter(|l| i != n && l.cast.is_some()) {
                (l.cast, l.recast) = (None, None);
                cdp.tell(Some(&l.session), "Page.stopScreencast", json!({}));
                p.raw = None;
            }
        }
        self.fit(view);
    }

    /// Lets go of a page of the view that was not looked at for the longest, if too many of them go on: one that
    /// nothing was typed in, if there is one.
    fn spare(&mut self, view: &str) {
        let Some(v) = self.views.get(view) else { return };
        let live = v
            .pages
            .iter()
            .enumerate()
            .filter(|(n, p)| *n != v.page && p.live.is_some());
        if live.clone().count() < self.ctx.limits.pages {
            return;
        }
        if let Some((n, _)) = live.min_by_key(|(_, p)| (p.used, p.seen)) {
            self.let_go(view, n);
        }
    }

    /// Closes the window of a page.
    fn let_go(&mut self, view: &str, n: usize) {
        let Some(p) = self.views.get_mut(view).map(|v| &mut v.pages[n]) else {
            return;
        };
        (p.making, p.made, p.raw, p.height, p.focus) = (None, None, None, None, Value::Null);
        // It is read anew once it is looked at, unless it is told why it is not shown.
        p.loading = p.error.is_none();
        p.frames.clear();
        let (live, list) = (p.live.take(), p.list.take());
        if let Some(l) = list {
            self.tell_list(view, n, l.id, None);
        }
        if let Some(l) = live {
            self.inner.retain(|_, of| *of != l.session);
            if let Some(cdp) = self.cdp() {
                cdp.tell(Some(&l.session), "Runtime.terminateExecution", json!({}));
            }
            self.close_target(&l.target);
        }
    }

    /// Takes the window that Chromium made for a page. It waits to be told to run: until then it answers nothing.
    fn take(&mut self, view: &str, n: usize, target: String, session: String) {
        let Some(cdp) = self.cdp() else { return };
        let Some(v) = self.views.get_mut(view) else {
            return self.close_target(&target);
        };
        let theme = v.theme;
        let p = &mut v.pages[n];
        (p.making, p.made, p.raw) = (None, None, None);
        p.live = Some(Live {
            input: input::queue(cdp.clone(), session.clone()),
            target,
            session: session.clone(),
            went: false,
            world: None,
            window: None,
            held: None,
            cast: None,
            recast: None,
            recasts: 0,
            pinged: false,
        });
        prepare(&cdp, &session, true);
        cdp.tell(
            Some(&session),
            "Emulation.setFocusEmulationEnabled",
            json!({ "enabled": true }),
        );
        emulate(&cdp, &session, theme);
        self.fit(view);
        cdp.tell(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}));
        self.beside(async move {
            settled(&cdp, &session).await;
            Done::Settled { session }
        });
    }

    /// The window is there: it goes to its page.
    fn go(&mut self, session: &str) {
        let Some(cdp) = self.cdp() else { return };
        let Some((view, n)) = self.page_of(session) else { return };
        let Some(v) = self.views.get_mut(&view) else { return };
        let page = &v.bundle.pages[n];
        let mut url = wall::url_of(&v.host, &page.file);
        if page.address {
            url = format!("{url}#theme={}", v.theme);
        }
        let p = &mut v.pages[n];
        if let Some(l) = &mut p.live {
            // What is asked of it from now on is not asked of the empty document.
            (l.went, l.world) = (true, None);
        }
        (p.going, p.loading) = (true, true);
        cdp.tell(Some(session), "Page.navigate", json!({ "url": url }));
        self.changed();
    }

    /// Has the page's window be as tall, stand where and give its pictures as the view needs it.
    fn fit(&mut self, view: &str) {
        let Some(cdp) = self.cdp() else { return };
        let Some(v) = self.views.get_mut(view) else { return };
        let (window, visible) = (v.window(), v.visible());
        let (card, range) = (v.layout.card, v.layout.range);
        let p = &mut v.pages[v.page];
        let Some(l) = &mut p.live else { return };
        if l.window != Some((window.width, window.height)) {
            l.window = Some((window.width, window.height));
            cdp.tell(
                Some(&l.session),
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": window.width, "height": window.height, "deviceScaleFactor": 0, "mobile": false }),
            );
        }
        let tall = window.height as f64;
        let held = card.then(|| hold_at(l.held.unwrap_or(0.0), range, tall, p.height.unwrap_or(0.0)));
        if let Some(world) = l.world {
            // Told anew though it is the same: the page may have grown to where it could not be held before.
            let y = held.map_or("null".into(), |y| y.to_string());
            if l.held != held || held.is_some_and(|y| y > 0.0) || !card {
                evaluate(&cdp, &l.session, world, &format!("gashoHtml.hold({y})"));
            }
        }
        l.held = held;
        let want = (visible && l.went).then_some((window, p.level));
        if l.cast != want {
            let before = std::mem::replace(&mut l.cast, want);
            l.recasts = 0;
            p.raw = None;
            v.again = true;
            start_cast(&cdp, l, window, before.is_some());
        }
        self.deliver(view);
    }

    // --- The pictures ---

    /// Sends the newest picture of what the view shows, if it is one to be sent now.
    fn deliver(&mut self, view: &str) {
        let Some(v) = self.views.get_mut(view) else { return };
        if !v.visible() || v.comparing {
            return;
        }
        let window = v.window();
        let Some(raw) = v.pages[v.page].raw.clone() else { return };
        // One of the size before is on its way still.
        if (raw.css.0 - window.width as f64).abs() > 1.0 || (raw.css.1 - window.height as f64).abs() > 1.0 {
            return;
        }
        let shows = |r: &Raw, (a, b): (f64, f64)| r.top <= a + 1.0 && r.top + r.css.1 >= b - 1.0;
        let mut seen = None;
        if v.layout.card {
            let Some(s) = v.seen() else { return };
            if !shows(&raw, s) {
                // The page is not where it is to be yet, or nothing was drawn as it moved.
                if let Some(l) = &mut v.pages[v.page].live {
                    l.recast
                        .get_or_insert_with(|| Instant::now() + RECAST * (1 << l.recasts.min(4)));
                }
                return;
            }
            seen = Some(s);
        }
        let last = v.sent.as_ref().filter(|s| s.page == v.page && s.layout == v.layout.n);
        let last = last.filter(|s| seen.is_none_or(|r| shows(&s.raw, r)));
        let must = v.again || last.is_none();
        if (!must && last.is_some_and(|s| s.raw.n == raw.n)) || v.unacked.len() >= UNACKED {
            return;
        }
        let now = Instant::now();
        let mut wait = None;
        if (self.ctx.pending)() > PENDING_LIMIT {
            wait = Some(now + PENDING_CHECK);
        } else if let Some(t) = v.sent_at.map(|t| t + PICTURE).filter(|t| *t > now) {
            wait = Some(t);
        }
        if let Some(t) = wait {
            self.frames_due = Some(self.frames_due.map_or(t, |d| d.min(t)));
            return;
        }
        // Where the picture holds more than is seen, a change of the rest alone is none.
        let more = seen.is_some_and(|(a, b)| raw.top < a - 1.0 || (raw.top + raw.css.1).min(b + 2.0) > b + 1.0);
        if let (false, true, Some(seen), Some(last)) = (must, more, seen, last) {
            v.comparing = true;
            let (last, view, n) = (last.raw.clone(), view.to_string(), raw.n);
            self.beside(async move {
                let differ = tokio::task::spawn_blocking(move || differ(&last, &raw, seen));
                let changed = differ.await.unwrap_or(true);
                Done::Compared { view, n, changed }
            });
            return;
        }
        self.send_picture(view, &raw);
    }

    fn send_picture(&mut self, view: &str, raw: &Arc<Raw>) {
        let Some(v) = self.views.get_mut(view) else { return };
        if !v.visible() {
            return;
        }
        if raw.data.len() > PICTURE_LIMIT {
            return self.coarser(view);
        }
        if v.told != Some(v.page) {
            self.send_states();
        }
        let Some(v) = self.views.get_mut(view) else { return };
        v.seq += 1;
        v.unacked.push_back(v.seq);
        v.again = false;
        v.sent_at = Some(Instant::now());
        v.sent = Some(Sent {
            page: v.page,
            layout: v.layout.n,
            raw: raw.clone(),
        });
        let frame = DaemonToHub::HtmlFrame {
            css_height: raw.css.1,
            css_width: raw.css.0,
            data: raw.data.clone(),
            height: Int(raw.height),
            layout: Int(v.layout.n),
            mime: DaemonToHubMime::ImageJpeg,
            page: v.bundle.pages[v.page].id.clone(),
            seq: Int(v.seq),
            top: if v.layout.card { raw.top } else { 0.0 },
            view: view.to_string(),
            width: Int(raw.width),
        };
        self.send(frame);
    }

    /// A picture was too large: the next is smaller, and comes at once.
    fn coarser(&mut self, view: &str) {
        let Some(v) = self.views.get_mut(view) else { return };
        let p = &mut v.pages[v.page];
        if p.level + 1 < LEVELS.len() {
            p.level += 1;
            v.again = true;
            self.fit(view);
        }
    }

    fn acked(&mut self, view: &str, seq: i64) {
        if let Some(v) = self.views.get_mut(view) {
            v.unacked.retain(|s| *s > seq);
            self.deliver(view);
        }
    }

    // --- What Chromium tells ---

    /// The page whose window has this session, or a frame or worker in it.
    fn page_of(&self, session: &str) -> Option<(String, usize)> {
        let session = self.inner.get(session).map_or(session, String::as_str);
        self.find_page(|p| p.live.as_ref().is_some_and(|l| l.session == session))
    }

    fn find_page(&self, f: impl Fn(&Page) -> bool) -> Option<(String, usize)> {
        self.views
            .iter()
            .find_map(|(id, v)| Some((id.clone(), v.pages.iter().position(&f)?)))
    }

    fn on_event(&mut self, e: Event) {
        let Some(cdp) = self.cdp() else { return };
        let p = &e.params;
        match (e.method.as_str(), e.session.as_deref()) {
            ("Target.attachedToTarget", _) => self.on_target(&cdp, e.session.as_deref(), p),
            ("Target.detachedFromTarget", _) => {
                let Some(gone) = p["sessionId"].as_str() else { return };
                if self.inner.remove(gone).is_some() {
                    return;
                }
                // The page closed itself.
                if let Some((view, n)) = self.page_of(gone) {
                    if let Some(v) = self.views.get_mut(&view) {
                        v.pages[n].live = None;
                        v.pages[n].fail(HtmlPageErrorKind::Failed, FAILED);
                    }
                    self.changed();
                }
            }
            ("Fetch.requestPaused", None) => self.on_request(&cdp, p),
            ("Page.javascriptDialogOpening", session) => {
                // At once: the page waits for it.
                let accept = matches!(p["type"].as_str(), Some("alert" | "beforeunload"));
                cdp.tell(session, "Page.handleJavaScriptDialog", json!({ "accept": accept }));
            }
            (method, Some(session)) => {
                if let Some((view, n)) = self.page_of(session) {
                    let own = !self.inner.contains_key(session);
                    self.on_page(&cdp, &view, n, own, method, p);
                }
            }
            _ => {}
        }
    }

    fn on_target(&mut self, cdp: &Arc<Cdp>, of: Option<&str>, p: &Value) {
        let info = &p["targetInfo"];
        let (Some(target), Some(session)) = (info["targetId"].as_str(), p["sessionId"].as_str()) else {
            return;
        };
        if let Some(of) = of {
            // A frame or a worker of a page, or of one of those.
            let page = self.inner.get(of).cloned().unwrap_or_else(|| of.to_string());
            self.inner.insert(session.to_string(), page);
            if info["type"] == "iframe" {
                prepare(cdp, session, false);
            } else {
                // A worker: what it is kept from is told in its own session, and so are the workers that it starts.
                cdp.tell(Some(session), "Audits.enable", json!({}));
                cdp.tell(Some(session), "Target.setAutoAttach", inner_attach());
            }
            return cdp.tell(Some(session), "Runtime.runIfWaitingForDebugger", json!({}));
        }
        if info["type"] != "page" {
            // A worker that the pages of a view share: what it is kept from is told with the page that is shown.
            let url = info["url"].as_str().unwrap_or_default();
            let url = url.strip_prefix("blob:").unwrap_or(url);
            let of = self.views.values().find(|v| wall::file_of(url, &v.host).is_some());
            if let Some(page) = of.and_then(|v| v.pages[v.page].live.as_ref()) {
                self.inner.insert(session.to_string(), page.session.clone());
                cdp.tell(Some(session), "Audits.enable", json!({}));
            }
            return cdp.tell(Some(session), "Runtime.runIfWaitingForDebugger", json!({}));
        }
        if self.others.contains(target) {
            return;
        }
        if let Some((view, n)) = self.find_page(|p| p.made.as_deref() == Some(target)) {
            return self.take(&view, n, target.into(), session.into());
        }
        // One that was asked for, before the answer to that, or one that a page opened: that never runs.
        self.unclaimed.insert(target.into(), session.into());
        if !self.ctx.wall.chromium {
            // (Without the wall, in the tests, it does, to show what the wall keeps from running.)
            cdp.tell(Some(session), "Runtime.runIfWaitingForDebugger", json!({}));
            return;
        }
        self.close_strangers();
    }

    /// Everything that Chromium would read from somewhere is held here: it is given the ticket's own files, and nothing
    /// else.
    fn on_request(&mut self, cdp: &Arc<Cdp>, p: &Value) {
        let (Some(request), Some(url)) = (p["requestId"].as_str(), p["request"]["url"].as_str()) else {
            return;
        };
        let kind = p["resourceType"].as_str().unwrap_or_default();
        let frame = p["frameId"].as_str().unwrap_or_default();
        let headers = &p["request"]["headers"];
        let own = self
            .views
            .iter()
            .find_map(|(id, v)| Some((id, wall::file_of(url, &v.host)?)));
        let own = own.map(|(id, file)| (id.clone(), file));
        let refuse = |why: &str| {
            let refused = json!({ "requestId": request, "errorReason": why });
            cdp.tell(None, "Fetch.failRequest", refused);
        };
        let main = self.find_page(|p| p.live.as_ref().is_some_and(|l| l.target == frame));
        if let Some((view, n)) = main.as_ref().filter(|_| kind == "Document") {
            let Some(v) = self.views.get_mut(view) else { return };
            let wanted = own.as_ref().is_some_and(|(_, file)| *file == v.bundle.pages[*n].file);
            // Any other way to go is the page's (Page.frameRequestedNavigation tells of it): it stays where it is.
            if !(wanted && std::mem::take(&mut v.pages[*n].going)) && self.ctx.wall.chromium {
                return refuse("Aborted");
            }
        }
        if let Some((view, file)) = own {
            let Some(v) = self.views.get(&view) else { return };
            // A worker that would stand between the pages and here, and go on without them.
            let service = ["Service-Worker", "service-worker"]
                .iter()
                .any(|h| !headers[*h].is_null());
            if service && self.ctx.wall.chromium {
                return refuse("BlockedByClient");
            }
            let (bundle, wall, cdp) = (v.bundle.clone(), self.ctx.wall, cdp.clone());
            let request = request.to_string();
            tokio::task::spawn_blocking(move || {
                let answer = wall::answer(&request, &bundle, &file, wall);
                cdp.tell(None, "Fetch.fulfillRequest", answer);
            });
            return;
        }
        if !self.ctx.wall.chromium {
            return cdp.tell(None, "Fetch.continueRequest", json!({ "requestId": request }));
        }
        refuse(if kind == "Document" {
            "Aborted"
        } else {
            "BlockedByClient"
        });
        let Some(kind) = blocked::kind_of_resource(kind).filter(|_| blocked::goes_out(url)) else {
            return;
        };
        let by_frame = || self.find_page(|p| p.frames.contains(frame));
        let by_site = || {
            let from = ["Referer", "Origin"].iter().filter_map(|h| headers[*h].as_str());
            let from: Vec<&str> = from.collect();
            let of = |v: &View| from.iter().any(|f| wall::file_of(f, &v.host).is_some());
            self.views
                .iter()
                .find(|(_, v)| of(v))
                .map(|(id, v)| (id.clone(), v.page))
        };
        if let Some((view, n)) = main.or_else(by_frame).or_else(by_site) {
            self.block(&view, n, kind, url);
        }
    }

    /// The page was kept from `url`.
    fn block(&mut self, view: &str, n: usize, kind: HtmlBlockedKind, url: &str) {
        let Some(p) = self.views.get_mut(view).map(|v| &mut v.pages[n]) else {
            return;
        };
        if p.blocked.add(kind, url) {
            let now = Instant::now();
            let next = p.blocked_told.map_or(now + STATE_GATHER, |t| (t + BLOCKED).max(now));
            p.blocked_due.get_or_insert(next);
        }
    }

    /// Tells of a page, or (not `own`) of a frame or worker in it that has a session of its own.
    fn on_page(&mut self, cdp: &Arc<Cdp>, view: &str, n: usize, own: bool, method: &str, e: &Value) {
        let Some(v) = self.views.get_mut(view) else { return };
        let p = &mut v.pages[n];
        let Some(l) = &mut p.live else { return };
        // The outermost frame has the target's ID.
        let main = |v: &Value| own && v.as_str() == Some(l.target.as_str());
        match method {
            "Page.screencastFrame" if own => {
                cdp.tell(
                    Some(&l.session),
                    "Page.screencastFrameAck",
                    json!({ "sessionId": e["sessionId"] }),
                );
                if l.cast.is_none() {
                    return;
                }
                let (Some(data), m) = (e["data"].as_str(), &e["metadata"]) else {
                    return;
                };
                let Some((width, height)) = jpeg_size(data) else { return };
                let number = |k: &str| m[k].as_f64().unwrap_or_default();
                let (css, top) = ((number("deviceWidth"), number("deviceHeight")), number("scrollOffsetY"));
                l.recast = None;
                // Chromium may draw anew what is as it was.
                let same = |r: &Arc<Raw>| (r.css, r.top) == (css, top) && r.data == data;
                if !p.raw.as_ref().is_some_and(same) {
                    self.raws += 1;
                    p.raw = Some(Arc::new(Raw {
                        n: self.raws,
                        data: data.to_string(),
                        width,
                        height,
                        css,
                        top,
                    }));
                }
                self.deliver(view);
            }
            "Page.frameAttached" => {
                p.frames.extend(e["frameId"].as_str().map(str::to_string));
            }
            "Page.frameDetached" if e["reason"] != "swap" => {
                p.frames.remove(e["frameId"].as_str().unwrap_or_default());
            }
            "Page.frameStoppedLoading" if main(&e["frameId"]) => {
                p.loading = false;
                self.changed();
            }
            "Page.frameNavigated" if main(&e["frame"]["id"]) => {
                let f = &e["frame"];
                let there = f["url"].as_str().and_then(|u| wall::file_of(u, &v.host));
                let failed = !f["unreachableUrl"].is_null();
                if there.as_ref() == Some(&v.bundle.pages[n].file) && !failed {
                    return;
                }
                if !l.went || (f["url"] == "about:blank" && p.strays == 0 && p.loading && !failed) {
                    return;
                }
                if !self.ctx.wall.chromium {
                    // (Without the wall, in the tests, it goes on there, to show what the wall keeps from it.)
                    return;
                }
                // It went where nothing is asked for (a blob: of its own): it is read again.
                p.strays += 1;
                if p.strays >= STRAYS || failed {
                    p.fail(HtmlPageErrorKind::Failed, FAILED);
                }
                self.let_go(view, n);
                self.tend(view);
                self.changed();
            }
            "Page.frameRequestedNavigation" => {
                let Some(url) = e["url"].as_str() else { return };
                let reason = e["reason"].as_str().unwrap_or_default();
                let (whole, form) = (main(&e["frameId"]), reason.starts_with("formSubmission"));
                let beside = matches!(e["disposition"].as_str(), Some("newTab" | "newWindow"));
                let to_top = whole || beside || !own && e["frameId"].as_str() == Some(l.target.as_str());
                match wall::file_of(url, &v.host) {
                    Some(_) if form || !to_top => {}
                    Some(_) if reason == "reload" => {
                        // The person had it begin again.
                        if v.acted() && std::mem::take(&mut v.may_link) {
                            self.reload(view, n);
                        }
                    }
                    Some(file) => self.link(view, n, &file, url),
                    None if !blocked::goes_out(url) => {}
                    None => {
                        let kind = match (form, to_top) {
                            (true, _) => HtmlBlockedKind::Form,
                            (false, true) => HtmlBlockedKind::Navigate,
                            (false, false) => HtmlBlockedKind::Load,
                        };
                        self.block(view, n, kind, url);
                    }
                }
            }
            "Page.windowOpen" => {
                let url = e["url"].as_str().unwrap_or_default();
                match wall::file_of(url, &v.host) {
                    Some(file) => self.link(view, n, &file, url),
                    None if blocked::goes_out(url) => self.block(view, n, HtmlBlockedKind::Navigate, url),
                    None => {}
                }
            }
            "Audits.issueAdded" => {
                let d = &e["issue"]["details"]["contentSecurityPolicyIssueDetails"];
                let (Some(url), Some(by)) = (d["blockedURL"].as_str(), d["violatedDirective"].as_str()) else {
                    return;
                };
                let out = blocked::goes_out(url) && wall::file_of(url, &v.host).is_none();
                if let Some(kind) = blocked::kind_of_directive(by).filter(|_| out) {
                    self.block(view, n, kind, url);
                }
            }
            "Inspector.targetCrashed" if own => {
                p.fail(HtmlPageErrorKind::Crashed, CRASHED);
                self.let_go(view, n);
                self.changed();
            }
            "Runtime.executionContextCreated" if own => {
                let c = &e["context"];
                if c["name"] == WORLD && main(&c["auxData"]["frameId"]) {
                    l.world = c["id"].as_i64();
                    l.held = None;
                    self.fit(view);
                }
            }
            "Runtime.executionContextsCleared" if own => l.world = None,
            "Runtime.executionContextDestroyed" if own && l.world == e["executionContextId"].as_i64() => {
                l.world = None;
            }
            "Runtime.bindingCalled" => {
                let told: Value = e["payload"]
                    .as_str()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                if e["name"] == SAY {
                    self.on_said(view, n, &told);
                } else if e["name"] == TELL {
                    let world = e["executionContextId"].as_i64().unwrap_or_default();
                    self.on_told(view, n, own, world, told);
                }
            }
            _ => {}
        }
    }

    /// What main.js tells: it runs in the page's own world, so this is the page's word.
    fn on_said(&mut self, view: &str, n: usize, told: &Value) {
        for url in told["rtc"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if blocked::goes_out(url) {
                self.block(view, n, HtmlBlockedKind::Connect, url);
            }
        }
        if let Some(r) = rect(&told["reveal"]) {
            self.reveal(view, n, r);
        }
    }

    /// What the scripts in gasho-daemon's own world tell.
    fn on_told(&mut self, view: &str, n: usize, own: bool, world: i64, mut told: Value) {
        if let Some(select) = told.get_mut("select").map(Value::take) {
            return self.on_list(view, n, own, world, select);
        }
        let h = &told["html"];
        if let Some(host) = h["hint"].as_str() {
            return self.block(view, n, HtmlBlockedKind::Other, host);
        }
        let Some(v) = self.views.get_mut(view).filter(|_| own) else {
            return;
        };
        let p = &mut v.pages[n];
        if p.live.as_ref().is_none_or(|l| l.world != Some(world) || !l.went) {
            return;
        }
        if let Some(height) = h["height"].as_f64() {
            // In a panel the page is as tall as in the card it was in last.
            if v.layout.card && p.height != Some(height) {
                p.height = Some(height);
                let shown = v.page == n;
                self.changed();
                if shown {
                    self.fit(view);
                }
            }
            self.show_named(view);
        } else if let Some(r) = rect(&h["reveal"]) {
            self.reveal(view, n, r);
        } else if let Some(focus) = h.get("focus") {
            p.focus = focus.clone();
            if v.page == n {
                self.send_focus(view);
            }
        }
    }

    fn send_focus(&self, view: &str) {
        let Some(v) = self.views.get(view).filter(|v| v.visible()) else {
            return;
        };
        let f = &v.pages[v.page].focus;
        let mut at = rect(&f["rect"]);
        if let (Some(r), false) = (&mut at, v.layout.card) {
            (r.x, r.y) = (
                f["seen"]["x"].as_f64().unwrap_or(r.x),
                f["seen"]["y"].as_f64().unwrap_or(r.y),
            );
        }
        self.send(DaemonToHub::HtmlFocus {
            editable: f["editable"] == true,
            page: v.bundle.pages[v.page].id.clone(),
            rect: at,
            view: view.to_string(),
        });
    }

    /// The page in a card went to show a place of it: the app is told, once for an input of the person.
    fn reveal(&mut self, view: &str, n: usize, at: BrowserRect) {
        let Some(v) = self.views.get_mut(view) else { return };
        let named = v.named.take_if(|_| v.page == n).is_some();
        if v.page != n || !v.layout.card || !(named || v.acted() && std::mem::take(&mut v.may_reveal)) {
            return;
        }
        let page = v.bundle.pages[n].id.clone();
        self.send(DaemonToHub::HtmlReveal {
            page,
            rect: at,
            view: view.to_string(),
        });
    }

    // --- The pages ---

    /// A page goes to a file of its own ticket: to another page, the view does, once for an input of the person.
    fn link(&mut self, view: &str, from: usize, file: &str, url: &str) {
        let Some(v) = self.views.get_mut(view) else { return };
        let Some(to) = v.bundle.pages.iter().position(|p| p.file == file) else {
            return;
        };
        if v.page != from || to == from || !v.acted() || !std::mem::take(&mut v.may_link) {
            return;
        }
        v.named = url
            .split_once('#')
            .map(|(_, name)| name.to_string())
            .filter(|n| !n.is_empty());
        self.look(view, to);
    }

    fn look(&mut self, view: &str, n: usize) {
        let Some(v) = self.views.get_mut(view) else { return };
        let before = std::mem::replace(&mut v.page, n);
        v.again = true;
        if let Some(l) = v.pages[before].list.take().filter(|_| before != n) {
            self.give_up(view, before, l);
        }
        self.changed();
        self.tend(view);
        self.show_named(view);
        self.send_focus(view);
    }

    /// Shows the part of the page that the link to it named, once the app knows the page and how tall it is.
    fn show_named(&mut self, view: &str) {
        let Some(cdp) = self.cdp() else { return };
        let Some(v) = self.views.get_mut(view) else { return };
        let p = &v.pages[v.page];
        let there = p
            .live
            .as_ref()
            .filter(|l| l.went && !p.loading || p.height.is_some() && l.went);
        let Some((l, world)) = there.and_then(|l| Some((l, l.world?))) else {
            return;
        };
        let Some(name) = v.named.clone().filter(|_| p.height.is_some() || !v.layout.card) else {
            return;
        };
        let session = l.session.clone();
        if !v.layout.card {
            v.named = None;
        }
        self.send_states();
        let name = serde_json::to_string(&name).unwrap_or_default();
        evaluate(&cdp, &session, world, &format!("gashoHtml.named({name})"));
    }

    /// Reads the page again from the start: in a window of its own, whatever became of the one before.
    fn reload(&mut self, view: &str, n: usize) {
        self.let_go(view, n);
        let Some(v) = self.views.get_mut(view) else { return };
        let p = &mut v.pages[n];
        (p.error, p.loading, p.strays, p.blocked_due) = (None, true, 0, None);
        let had = std::mem::take(&mut p.blocked).count() > 0;
        v.again = true;
        if had {
            let none = v.told_blocked(view, n);
            self.send(none);
        }
        self.changed();
        self.tend(view);
    }

    // --- The lists of <select>s ---

    fn on_list(&mut self, view: &str, n: usize, own: bool, world: i64, mut told: Value) {
        let Some(number) = told["n"].as_i64() else { return };
        let Some(cdp) = self.cdp() else { return };
        let Some(v) = self.views.get_mut(view) else { return };
        let acted = v.acted() && v.page == n && v.visible();
        let held = v.pages[n].live.as_ref().and_then(|l| l.held).unwrap_or(0.0);
        let p = &mut v.pages[n];
        let Some(mut page) = p.read(&cdp).filter(|_| own) else {
            return;
        };
        page.world = world;
        let here = p.list.as_ref().is_some_and(|l| l.page.world == world);
        let list = match told.get_mut("list").map(Value::take) {
            None => {
                if let Some(l) = p.list.take_if(|l| here && l.n == number) {
                    self.tell_list(view, n, l.id, None);
                }
                return;
            }
            Some(l) => serde_json::from_value::<BrowserSelectList>(l).ok(),
        };
        let wanted = if told["again"] == true { here } else { acted };
        if let Some(l) = p.list.take() {
            self.give_up(view, n, l);
        }
        let Some(mut list) = list.filter(|_| wanted) else {
            tokio::spawn(async move { page.choose(number, None).await });
            return;
        };
        list.rect.y += held;
        self.lists += 1;
        let id = format!("l{}", self.lists);
        if let Some(v) = self.views.get_mut(view) {
            v.pages[n].list = Some(List {
                id: id.clone(),
                page,
                n: number,
                disabled: list.options.iter().map(|o| o.disabled == Some(true)).collect(),
            });
        }
        self.tell_list(view, n, id, Some(list));
    }

    fn tell_list(&self, view: &str, n: usize, id: String, list: Option<BrowserSelectList>) {
        let Some(v) = self.views.get(view) else { return };
        self.send(DaemonToHub::HtmlSelect {
            id,
            list,
            page: v.bundle.pages[n].id.clone(),
            view: view.to_string(),
        });
    }

    /// Closes a list in the page and in the app.
    fn give_up(&self, view: &str, n: usize, l: List) {
        self.tell_list(view, n, l.id, None);
        tokio::spawn(async move { l.page.choose(l.n, None).await });
    }

    fn choose(&mut self, view: String, n: usize, id: &str, selected: Option<Vec<Int>>) {
        let list = self
            .views
            .get_mut(&view)
            .and_then(|v| v.pages[n].list.take_if(|l| l.id == id));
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
            send(refused(
                &view,
                "html.select.choose",
                "それは選べませんでした。もう一度開いて選んでください。",
            ));
        });
    }

    // --- What the apps ask ---

    fn on_hub(&mut self, m: HubToDaemon) {
        use HubToDaemon as H;
        let page = |s: &Run, view: &str, id: &str| {
            let v = s.views.get(view)?;
            v.bundle.pages.iter().position(|p| p.id == id)
        };
        match m {
            H::HtmlClose { view } => {
                self.drop_view(&view);
            }
            H::HtmlShow { view, shown, range } => {
                let Some(v) = self.views.get_mut(&view) else { return };
                let before = v.visible();
                v.shown = shown;
                v.take_range(range.and_then(range_of));
                v.again |= !before && v.visible();
                if before && !v.visible() {
                    v.unacked.clear();
                }
                self.seat(&view);
                self.tend(&view);
            }
            H::HtmlLayout {
                view,
                layout,
                place,
                width,
                height,
                scale,
                range,
            } => {
                let Some(v) = self.views.get_mut(&view) else { return };
                v.layout = Layout::new(layout, place, width, height, scale, range);
                v.tall = v.layout.size.height;
                v.take_range(v.layout.range);
                v.again = true;
                self.seat(&view);
                self.tend(&view);
                // Its height was let be in a panel.
                let l = self.views.get(&view).and_then(|v| v.pages[v.page].live.as_ref());
                if let (Some(cdp), Some((l, world))) = (self.cdp(), l.and_then(|l| Some((l, l.world?)))) {
                    evaluate(&cdp, &l.session, world, "gashoHtml.measure()");
                }
                self.send_focus(&view);
            }
            H::HtmlPageSelect { view, page: id } => match page(self, &view, &id) {
                Some(n) => {
                    if let Some(v) = self.views.get_mut(&view) {
                        v.named = None;
                    }
                    self.look(&view, n);
                }
                None => self.no_page(&view, "html.page.select", None),
            },
            H::HtmlReload { view, page: id } => match page(self, &view, &id) {
                Some(n) => self.reload(&view, n),
                None => self.no_page(&view, "html.reload", None),
            },
            H::HtmlTheme { view, theme } => {
                let Some(cdp) = self.cdp() else {
                    if let Some(v) = self.views.get_mut(&view) {
                        v.theme = theme;
                    }
                    return;
                };
                let Some(v) = self.views.get_mut(&view) else { return };
                v.theme = theme;
                v.again = true;
                for (b, p) in v.bundle.pages.iter().zip(&v.pages) {
                    let Some(l) = &p.live else { continue };
                    emulate(&cdp, &l.session, theme);
                    if let Some(world) = l.world.filter(|_| b.address) {
                        evaluate(&cdp, &l.session, world, &format!("gashoHtml.theme(\"{theme}\")"));
                    }
                }
                self.deliver(&view);
            }
            H::HtmlInput { view, page: id, input } => {
                if let Some(n) = page(self, &view, &id) {
                    self.input(&view, n, input);
                }
            }
            H::HtmlFrameAck { view, seq } => self.acked(&view, seq.0),
            H::HtmlSelectionGet {
                view,
                request_id,
                page: id,
            } => {
                let Some(n) = page(self, &view, &id) else {
                    return self.no_page(&view, "html.selection.get", Some(request_id));
                };
                let cdp = self.cdp();
                let read = self.views.get(&view).and_then(|v| v.pages[n].read(&cdp?));
                let send = self.ctx.send.clone();
                tokio::spawn(async move {
                    let found = match read {
                        None => Ok((String::new(), false)),
                        Some(page) => page.selection().await,
                    };
                    let (text, truncated, error) = match found {
                        Ok((text, more)) => (text, more.then_some(true), None),
                        Err(e) => (String::new(), None, Some(e)),
                    };
                    send(DaemonToHub::HtmlSelection {
                        error,
                        page: id,
                        request_id,
                        text,
                        truncated,
                        view,
                    });
                });
            }
            H::HtmlSelectChoose {
                view,
                page: at,
                id,
                selected,
            } => {
                if let Some(n) = page(self, &view, &at) {
                    self.acts(&view, n, true);
                    self.choose(view, n, &id, selected);
                }
            }
            H::HtmlSourceGet {
                view,
                request_id,
                page: id,
                offset,
            } => {
                let Some(n) = page(self, &view, &id) else {
                    return self.no_page(&view, "html.source.get", Some(request_id));
                };
                let Some(bundle) = self.views.get(&view).map(|v| v.bundle.clone()) else {
                    return;
                };
                let send = self.ctx.send.clone();
                tokio::task::spawn_blocking(move || {
                    let part = source_part(bundle.read(&bundle.pages[n].file), offset.0);
                    let (error, (text, size, next)) = match part {
                        Ok(p) => (None, p),
                        Err(e) => (Some(e.to_string()), (String::new(), 0, None)),
                    };
                    send(DaemonToHub::HtmlSource {
                        error,
                        next: next.map(|n| Int(n as i64)),
                        offset,
                        page: id,
                        request_id,
                        size: Int(size as i64),
                        text,
                        view,
                    });
                });
            }
            H::HtmlRefused {
                view: Some(view),
                message,
                seq,
                ..
            } => match message.as_str() {
                "html.frame" => {
                    self.coarser(&view);
                    let last = self.views.get(&view).map_or(0, |v| v.seq);
                    self.acked(&view, seq.map_or(last, |s| s.0));
                }
                "html.select" => {
                    let Some(v) = self.views.get_mut(&view) else { return };
                    let n = v.page;
                    if let Some(l) = v.pages[n].list.take() {
                        tokio::spawn(async move { l.page.choose(l.n, None).await });
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn no_page(&self, view: &str, message: &str, request_id: Option<String>) {
        if self.views.contains_key(view) {
            let mut m = refused(view, message, NO_PAGE);
            if let DaemonToHub::HtmlRefused { request_id: r, .. } = &mut m {
                *r = request_id;
            }
            self.send(m);
        }
    }

    /// The person did something in the page. `anew`: more than to end what was begun, so that it may move the
    /// conversation, or go to another page, once more.
    fn acts(&mut self, view: &str, n: usize, anew: bool) {
        let Some(v) = self.views.get_mut(view) else { return };
        v.input = Some(Instant::now());
        if anew {
            (v.may_reveal, v.may_link) = (true, true);
        }
        if !std::mem::replace(&mut v.pages[n].used, true) {
            self.seat(view);
        }
    }

    fn input(&mut self, view: &str, n: usize, mut input: BrowserInput) {
        let Some(v) = self.views.get_mut(view).filter(|v| v.page == n) else {
            return;
        };
        let (card, tall) = (v.layout.card, v.tall as f64);
        let Some(l) = v.pages[n].live.as_ref().filter(|l| l.went) else {
            return;
        };
        let tx = l.input.clone();
        let held = l.held.filter(|_| card).unwrap_or(0.0);
        let mut acts = None;
        match &mut input {
            BrowserInput::Wheel { .. } if card => return,
            BrowserInput::Wheel { .. } | BrowserInput::Unrecognized => {}
            BrowserInput::Mouse { action, y, .. } => {
                *y -= held;
                let outside = card && !(0.0..=tall).contains(y);
                match action {
                    // Where the picture that was pressed is not any more.
                    Action::Down if outside => return,
                    Action::Down => acts = Some(true),
                    Action::Up => acts = Some(false),
                    _ => {}
                }
            }
            BrowserInput::Key { action, .. } => acts = Some(*action == Action::Down),
            BrowserInput::Text { .. } | BrowserInput::Compose { .. } => acts = Some(true),
        }
        if let Some(anew) = acts {
            self.acts(view, n, anew);
        }
        let _ = tx.send(Step::Input(input));
    }
}

pub const IDLE: &str = "使っていないあいだに閉じました。";

fn is_used(v: &View) -> bool {
    v.pages.iter().any(|p| p.used)
}

pub fn refused(view: &str, message: &str, error: &str) -> DaemonToHub {
    DaemonToHub::HtmlRefused {
        error: error.into(),
        message: message.into(),
        request_id: None,
        seq: None,
        view: Some(view.into()),
    }
}

/// Where a page of the height `whole` is held in a window as tall as `tall`, so that all of `range` is in it: where it
/// is, if that will do, else with what is seen in the middle.
fn hold_at(now: f64, range: Option<(f64, f64)>, tall: f64, whole: f64) -> f64 {
    let most = (whole - tall).max(0.0);
    let now = now.min(most);
    let Some((top, height)) = range else { return now };
    let end = (top + height).min(whole.max(0.0));
    if now <= top && now + tall >= end {
        return now;
    }
    (top - (tall - height).max(0.0) / 2.0).round().clamp(0.0, most.floor())
}

/// Whether two pictures of a page differ in what is seen, from where to where of the page.
fn differ(a: &Raw, b: &Raw, (from, to): (f64, f64)) -> bool {
    let part = |r: &Raw| {
        let bytes = base64::engine::general_purpose::STANDARD.decode(&r.data).ok()?;
        let cursor = zune_jpeg::zune_core::bytestream::ZCursor::new(&bytes);
        let pixels = zune_jpeg::JpegDecoder::new(cursor).decode().ok()?;
        let row = pixels.len() / usize::try_from(r.height).ok()?.max(1);
        let fine = r.height as f64 / r.css.1;
        let at = |y: f64| (((y - r.top) * fine).round().max(0.0) as usize * row).min(pixels.len());
        Some(pixels[at(from)..at(to)].to_vec())
    };
    if (a.width, a.height) != (b.width, b.height) {
        return true;
    }
    match (part(a), part(b)) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    }
}

type Part = (String, usize, Option<usize>);

/// A part of a source from `offset`, a byte of it as UTF-8: the part, the size of the whole and where the next is.
fn source_part(source: Option<Vec<u8>>, offset: i64) -> Result<Part, &'static str> {
    let source = source.ok_or("ソースが残っていません。")?;
    let source = String::from_utf8_lossy(&source);
    let from = usize::try_from(offset).unwrap_or(usize::MAX);
    if !source.is_char_boundary(from) || (from > 0 && from == source.len()) {
        return Err("ソースの続きの場所が正しくありません。");
    }
    let mut to = (from + PART).min(source.len());
    while !source.is_char_boundary(to) {
        to -= 1;
    }
    Ok((
        source[from..to].to_string(),
        source.len(),
        (to < source.len()).then_some(to),
    ))
}

fn evaluate(cdp: &Cdp, session: &str, world: i64, expression: &str) {
    let ask = json!({ "expression": expression, "contextId": world });
    cdp.tell(Some(session), "Runtime.evaluate", ask);
}

/// Has the pages that ask what the person prefers be told the theme.
fn emulate(cdp: &Cdp, session: &str, theme: HtmlTheme) {
    let prefers = json!([{ "name": "prefers-color-scheme", "value": theme.to_string() }]);
    cdp.tell(
        Some(session),
        "Emulation.setEmulatedMedia",
        json!({ "features": prefers }),
    );
}

/// Has the frames and workers of a session told, each with a session of its own, before they run.
fn inner_attach() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })
}

/// Tells Chromium what is to be told of a page, or of a frame in it with a session of its own.
fn prepare(cdp: &Cdp, session: &str, own: bool) {
    for (method, params) in [
        ("Page.enable", json!({})),
        ("Runtime.enable", json!({})),
        ("Audits.enable", json!({})),
        ("Page.setInterceptFileChooserDialog", json!({ "enabled": true })),
        ("Target.setAutoAttach", inner_attach()),
        (
            "Runtime.addBinding",
            json!({ "name": TELL, "executionContextName": WORLD }),
        ),
        ("Runtime.addBinding", json!({ "name": SAY })),
        ("Page.addScriptToEvaluateOnNewDocument", json!({ "source": MAIN })),
        (
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": SCRIPT, "worldName": WORLD }),
        ),
        (
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": PAGE, "worldName": WORLD }),
        ),
    ] {
        cdp.tell(Some(session), method, params);
    }
    if own {
        cdp.tell(Some(session), "Inspector.enable", json!({}));
    }
}

/// Has the pictures of the page's window taken, as `l.cast` says, or no more. For a document that has only just come,
/// Chromium may refuse, or give none until the page changes: `recast` is when to look again.
fn start_cast(cdp: &Cdp, l: &mut Live, window: Size, before: bool) {
    if before {
        cdp.tell(Some(&l.session), "Page.stopScreencast", json!({}));
    }
    l.recast = l.cast.map(|_| Instant::now() + RECAST * (1 << l.recasts.min(4)));
    if let Some((size, level)) = l.cast {
        let (quality, part) = LEVELS[level];
        // Chromium draws with FINENESS: no picture is finer.
        let scale = size.scale.min(FINENESS) * part;
        let px = |css: i64| (css as f64 * scale).round() as i64;
        cdp.tell(
            Some(&l.session),
            "Page.startScreencast",
            json!({ "format": "jpeg", "quality": quality, "maxWidth": px(window.width), "maxHeight": px(window.height) }),
        );
    }
}

/// Whether nothing comes from a page at all, asked once more.
async fn silent(cdp: &Cdp, session: &str) -> bool {
    let ask = json!({ "expression": "1" });
    let r = cdp.call_within(Duration::from_secs(1), Some(session), "Runtime.evaluate", ask);
    r.await.is_err_and(|e| e.contains("応答していません"))
}

/// A context of its own for a view: nothing that its pages keep is seen by another, and it goes with the view.
async fn new_context(cdp: &Cdp) -> Result<String, String> {
    let r = cdp
        .call(None, "Target.createBrowserContext", json!({ "disposeOnDetach": true }))
        .await?;
    let id = r["browserContextId"].as_str().unwrap_or_default().to_string();
    for (method, params) in [
        (
            "Browser.setDownloadBehavior",
            json!({ "behavior": "deny", "browserContextId": id }),
        ),
        // Those that are not named are denied, without a question.
        (
            "Browser.grantPermissions",
            json!({ "permissions": [], "browserContextId": id }),
        ),
    ] {
        cdp.call(None, method, params).await?;
    }
    Ok(id)
}

async fn next(events: &mut Option<mpsc::UnboundedReceiver<Event>>) -> Option<Event> {
    match events {
        Some(e) => e.recv().await,
        None => std::future::pending().await,
    }
}

/// Starts Chromium with its data in `data`, behind the wall (wall.rs).
async fn launch(ctx: &Arc<Ctx>, data: &Path) -> Result<Box<Started>, NotStarted> {
    let finding = ctx.clone();
    let program = tokio::task::spawn_blocking(move || (finding.find)())
        .await
        .ok()
        .flatten()
        .ok_or(NotStarted::Missing)?;
    let failed = |e: String| NotStarted::Failed(format!("HTML を描く Chromium を起動できませんでした：{e}"));
    store::private_folder(data).map_err(|e| failed(e.to_string()))?;
    let flags = (ctx.flags)(data);
    let started = process::start_with(&program, data, &ctx.dir.join("shim"), &ctx.env, &flags).await;
    let (chromium, events) = started.map_err(NotStarted::Failed)?;
    let cdp = chromium.cdp.clone();
    let version = cdp.call(None, "Browser.getVersion", json!({})).await.map_err(failed)?;
    if !wall::is_recent(version["product"].as_str().unwrap_or_default()) {
        chromium.end().await;
        return Err(NotStarted::Failed(OLD.into()));
    }
    let targets = cdp.call(None, "Target.getTargets", json!({})).await.map_err(failed)?;
    let targets = targets["targetInfos"].as_array().into_iter().flatten();
    let others = targets
        .filter_map(|t| t["targetId"].as_str().map(str::to_string))
        .collect();
    let kinds = json!([{ "type": "page" }, { "type": "shared_worker" }, { "type": "service_worker" }]);
    for (method, params) in [
        ("Browser.setDownloadBehavior", json!({ "behavior": "deny" })),
        // For the whole browser: the requests of every frame and worker, whatever its session is told.
        ("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*" }] })),
        (
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true, "filter": kinds }),
        ),
    ] {
        cdp.call(None, method, params).await.map_err(failed)?;
    }
    Ok(Box::new(Started {
        chromium,
        events,
        others,
    }))
}

/// Removes a folder. What a process that just ended still wrote is waited for.
async fn remove(dir: &Path) {
    for _ in 0..20 {
        let d = dir.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(d)).await;
        if !dir.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    log!("reply html: could not remove Chromium's data");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_held_so_that_all_that_is_seen_is_in_the_window() {
        let at = |now, range, tall, whole| hold_at(now, Some(range), tall, whole);
        assert_eq!(at(0.0, (0.0, 400.0), 400.0, 3000.0), 0.0);
        assert_eq!(at(0.0, (1200.0, 600.0), 600.0, 3000.0), 1200.0);
        // It stays while that will do, and no page is scrolled beyond its end.
        assert_eq!(at(1200.0, (1250.0, 300.0), 600.0, 3000.0), 1200.0);
        assert_eq!(at(1200.0, (2000.0, 300.0), 600.0, 3000.0), 1850.0);
        assert_eq!(at(0.0, (2900.0, 600.0), 600.0, 3000.0), 2400.0);
        assert_eq!(at(500.0, (0.0, 400.0), 400.0, 300.0), 0.0);
        assert_eq!(hold_at(900.0, None, 400.0, 1000.0), 600.0);
    }

    #[test]
    fn a_source_comes_in_parts_that_end_with_a_whole_character() {
        let source = "あ".repeat(100_000);
        let bytes = || Some(source.clone().into_bytes());
        let (mut text, mut at) = (String::new(), 0);
        loop {
            let (part, size, next) = source_part(bytes(), at).unwrap();
            assert_eq!(size, 300_000);
            assert!(part.len() <= PART);
            text += &part;
            match next {
                Some(n) => at = n as i64,
                None => break,
            }
        }
        assert_eq!(text, source);
        for wrong in [-1, 1, 300_000, 300_003] {
            assert!(source_part(bytes(), wrong).is_err(), "{wrong}");
        }
        assert_eq!(source_part(Some(Vec::new()), 0), Ok((String::new(), 0, None)));
        assert_eq!(
            source_part(Some(b"a\xff".to_vec()), 0),
            Ok(("a\u{fffd}".into(), 4, None))
        );
        assert!(source_part(None, 0).is_err());
    }
}
