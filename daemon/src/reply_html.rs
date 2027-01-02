// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML that agents put in their replies (4rtofl/Gasho.Epic#1787): a card in the conversation shows the page, and the
// person operates it there. Gasho.Hub's docs/reply-html.md says how the messages go; ../../docs/reply-html.md says how
// this side is made.
//
// An agent hands a file or a folder over with a tool (tools.rs), which copies it (store.rs) and gives a ticket for the
// reply. ReplyHtmls hands the messages of each view of a ticket to the task of its session (run.rs), which draws the
// pages in a Chromium that reaches nothing outside of the ticket (wall.rs) and tells what a page was kept from
// (blocked.rs). It shares the parts that speak to Chromium with the session's browser (browser.rs), but neither its
// Chromium nor anything that is kept.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{DaemonToHub, HtmlEndReason as Reason, HtmlTheme, HubToDaemon, TranscriptBlock};
use indexmap::IndexMap;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::browser::chromium;
use crate::browser::{PendingFn, SendFn};
use crate::log;

mod blocked;
mod run;
mod store;
// Some of it is for what is read of a folder (store/read.rs).
#[cfg_attr(windows, allow(dead_code))]
mod text;
pub mod tools;
mod wall;

#[cfg(all(test, unix))]
mod tests;

pub use run::Layout;
use run::{Msg, Open, Run};
use store::Store;
use wall::Wall;

/// How long a session may be missing from the lists before its HTML goes (as its browser: browser.rs).
const MISSING: Duration = Duration::from_secs(10 * 60);
/// How long the end of gasho-daemon waits for the Chromiums to end.
const STOP_WAIT: Duration = Duration::from_secs(6);

const NO_SESSION: &str = "セッションが見つかりません。";
/// The same for a ticket of another session as for one that is nowhere: an answer does not tell them apart.
const NO_TICKET: &str = "この HTML は見つかりません。";
const GONE: &str = "この HTML の写しが残っていません。";

/// How much goes on at a time on one working server (docs/reply-html.md says how they were measured).
#[derive(Clone, Copy)]
struct Limits {
    /// The views, of all sessions.
    views: usize,
    /// The pages of one view that go on without being looked at.
    pages: usize,
    /// How long a view that is not seen goes on: one that nothing was typed or pressed in, and one that has it.
    idle: Duration,
    used_idle: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            views: 12,
            pages: 4,
            idle: Duration::from_secs(10 * 60),
            used_idle: Duration::from_secs(60 * 60),
        }
    }
}

/// A view that is open.
struct Seat {
    /// Which it is: another of the same name may follow it before its task lets go of it.
    n: u64,
    tx: mpsc::UnboundedSender<Msg>,
    /// Since when it is not seen.
    hidden: Option<Instant>,
    used: bool,
}

type FindFn = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;
type FlagsFn = Box<dyn Fn(&Path) -> Vec<String> + Send + Sync>;

/// What the sessions have in common.
struct Ctx {
    /// The state folder's html/.
    dir: PathBuf,
    env: IndexMap<String, String>,
    /// Finds Chromium. Blocks.
    find: FindFn,
    /// The flags that a Chromium with its data in this folder is started with, besides those of every one.
    flags: FlagsFn,
    wall: Wall,
    limits: Limits,
    send: SendFn,
    pending: PendingFn,
    /// By view.
    seats: Mutex<HashMap<String, Seat>>,
}

impl Ctx {
    fn missing(&self) -> String {
        let may = chromium::for_this_machine().is_some() && !chromium::bars_sandbox(Path::new("/proc"));
        let how = if may {
            "ブラウザーのパネルから Chromium を取ってくるか、Chrome を入れてください。"
        } else {
            "Chrome か Chromium を入れてください。"
        };
        format!("この working server に、HTML を描く Chromium がありません。{how}")
    }

    /// When a view that is not seen since `hidden` is let go.
    fn idle_at(&self, hidden: Instant, used: bool) -> Option<Instant> {
        hidden.checked_add(if used { self.limits.used_idle } else { self.limits.idle })
    }

    /// A place for a view, if need be that of one that is not seen: one that nothing was typed in before the others,
    /// and the one not seen for the longest. The number of the place; None: all are seen.
    fn take(&self, view: &str, tx: &mpsc::UnboundedSender<Msg>) -> Option<u64> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let mut seats = self.seats.lock().unwrap();
        if seats.len() >= self.limits.views && !seats.contains_key(view) {
            let unseen = seats.iter().filter_map(|(v, s)| Some(((s.used, s.hidden?), v.clone())));
            let (_, idle) = unseen.min()?;
            if let Some(s) = seats.remove(&idle) {
                let _ = s.tx.send(Msg::Idle(idle));
            }
        }
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let seat = Seat {
            n,
            tx: tx.clone(),
            hidden: None,
            used: false,
        };
        seats.insert(view.to_string(), seat);
        Some(n)
    }

    fn seat(&self, view: &str, n: u64, hidden: Option<Instant>, used: bool) {
        if let Some(s) = self.seats.lock().unwrap().get_mut(view).filter(|s| s.n == n) {
            (s.hidden, s.used) = (hidden, used);
        }
    }

    fn leave(&self, view: &str, n: u64) {
        let mut seats = self.seats.lock().unwrap();
        if seats.get(view).is_some_and(|s| s.n == n) {
            seats.remove(view);
        }
    }
}

/// The view that a message is about.
fn view_of(m: &HubToDaemon) -> Option<&str> {
    use HubToDaemon as H;
    match m {
        H::HtmlClose { view }
        | H::HtmlShow { view, .. }
        | H::HtmlLayout { view, .. }
        | H::HtmlPageSelect { view, .. }
        | H::HtmlReload { view, .. }
        | H::HtmlTheme { view, .. }
        | H::HtmlInput { view, .. }
        | H::HtmlFrameAck { view, .. }
        | H::HtmlSelectionGet { view, .. }
        | H::HtmlSelectChoose { view, .. }
        | H::HtmlSourceGet { view, .. } => Some(view),
        H::HtmlRefused { view, .. } => view.as_deref(),
        _ => None,
    }
}

/// html.open.
pub struct Asked {
    pub view: String,
    pub session: String,
    pub ticket: String,
    pub page: Option<String>,
    pub layout: Layout,
    pub theme: HtmlTheme,
}

pub struct ReplyHtmls {
    ctx: Arc<Ctx>,
    store: Store,
    /// The task of each session that a view was opened of.
    runs: Mutex<HashMap<String, mpsc::UnboundedSender<Msg>>>,
    /// Since when a session that has HTML is not in the lists.
    missing: Mutex<HashMap<String, Instant>>,
}

impl ReplyHtmls {
    /// `state_dir`: the files are in its html/. `env`: what the Chromiums run with.
    pub fn new(state_dir: &Path, env: IndexMap<String, String>, send: SendFn, pending: PendingFn) -> ReplyHtmls {
        // One that was downloaded is the browser's.
        let downloaded = state_dir.join("browser").join("chromium");
        ReplyHtmls::with(Ctx {
            dir: state_dir.join("html"),
            env,
            find: Box::new(move || chromium::find(&downloaded)),
            flags: Box::new(|_| wall::FLAGS.iter().map(|f| f.to_string()).collect()),
            wall: Wall::default(),
            limits: Limits::default(),
            send,
            pending,
            seats: Mutex::default(),
        })
    }

    fn with(ctx: Ctx) -> ReplyHtmls {
        // The data of a Chromium whose gasho-daemon was killed.
        let _ = std::fs::remove_dir_all(ctx.dir.join("chromium"));
        ReplyHtmls {
            store: Store::new(ctx.dir.join("tickets")),
            ctx: Arc::new(ctx),
            runs: Mutex::default(),
            missing: Mutex::default(),
        }
    }

    /// Copies the HTML at `asked` in the session's folder for a reply: the line to put in it, and what it names. Err: why
    /// not, for the agent. Blocks.
    pub fn put(&self, session: &str, folder: &Path, asked: &str) -> Result<Put, String> {
        let bundle = self.store.put(session, folder, asked)?;
        Ok(Put {
            line: text::line_of(&bundle.ticket),
            pages: bundle.pages.iter().map(|p| p.title.clone()).collect(),
        })
    }

    /// Tells, in what goes to the Gasho server of a conversation, what the tickets in the agent's texts name.
    pub fn tell_of(&self, m: &mut DaemonToHub) {
        let (session, entries) = match m {
            DaemonToHub::TranscriptAppend { session_id, entries }
            | DaemonToHub::TranscriptPage {
                session_id, entries, ..
            } => (session_id, entries),
            _ => return,
        };
        for e in entries
            .iter_mut()
            .filter(|e| e.role == gasho_protocol::TranscriptEntryRole::Assistant)
        {
            for b in &mut e.blocks {
                if let TranscriptBlock::Text { html, text, .. } = b {
                    *html = self.store.told(session, text);
                }
            }
        }
    }

    /// Opens a view of a ticket; answered with html.opened. False, and no answer yet: the session has no such ticket
    /// (then no_ticket).
    pub fn open(&self, asked: Asked) -> bool {
        // Held until the session's task is told of it (remove).
        let mut runs = self.runs.lock().unwrap();
        let Asked {
            view,
            session,
            ticket,
            page,
            layout,
            theme,
        } = asked;
        let Some(bundle) = self.store.get(&session, &ticket) else {
            return false;
        };
        if bundle.pages.iter().any(|p| bundle.size(&p.file).is_none()) {
            self.refuse(view, Reason::Gone, GONE);
            return true;
        }
        let tx = runs.entry(session).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            tokio::spawn(Run::new(self.ctx.clone(), tx.clone(), rx).run());
            tx
        });
        let Some(seat) = self.ctx.take(&view, tx) else {
            let why = format!(
                "同時に開いておける HTML は {} までです。見えている HTML を閉じてから、開き直してください。",
                self.ctx.limits.views
            );
            self.refuse(view, Reason::Limit, &why);
            return true;
        };
        let _ = tx.send(Msg::Open(Box::new(Open {
            view,
            seat,
            bundle,
            page,
            layout,
            theme,
        })));
        true
    }

    /// Refuses a view whose ticket its session does not have. `known`: whether there is such a session.
    pub fn no_ticket(&self, view: String, known: bool) {
        match known {
            true => self.refuse(view, Reason::NoTicket, NO_TICKET),
            false => self.refuse(view, Reason::NoSession, NO_SESSION),
        }
    }

    fn refuse(&self, view: String, reason: Reason, error: &str) {
        (self.ctx.send)(DaemonToHub::HtmlOpened {
            error: Some(error.into()),
            reason: Some(reason),
            view,
        });
    }

    /// A message of the Gasho server about a view; one that is not is given back.
    pub fn on_message(&self, m: HubToDaemon) -> Option<HubToDaemon> {
        let Some(view) = view_of(&m) else {
            // A refusal of a message whose view the Gasho server could not read.
            return (!matches!(m, HubToDaemon::HtmlRefused { .. })).then_some(m);
        };
        let tx = {
            let mut seats = self.ctx.seats.lock().unwrap();
            match m {
                // At once, for one that is opened next.
                HubToDaemon::HtmlClose { .. } => seats.remove(view).map(|s| s.tx),
                _ => seats.get(view).map(|s| s.tx.clone()),
            }
        };
        if let Some(tx) = tx {
            let _ = tx.send(Msg::Hub(Box::new(m)));
        }
        None
    }

    /// The connection to the Gasho server ended, and every view with it.
    pub fn close_views(&self) {
        self.ctx.seats.lock().unwrap().clear();
        for tx in self.runs.lock().unwrap().values() {
            let _ = tx.send(Msg::Unwatched);
        }
    }

    /// The session has another ID now.
    pub fn rekey(&self, from: &str, to: &str) {
        self.store.rekey(from, to);
        let mut runs = self.runs.lock().unwrap();
        if let Some(tx) = runs.remove(from) {
            runs.insert(to.to_string(), tx);
        }
    }

    /// `to` took over the conversation of `from`, and the HTML in it.
    pub fn fork(&self, from: &str, to: &str) {
        self.store.fork(from, to);
    }

    /// The sessions that have HTML.
    pub fn sessions(&self) -> Vec<String> {
        self.store.sessions()
    }

    /// Tells whether a session of `sessions` is still in the lists. One that is not for MISSING is over.
    pub async fn seen(&self, session: &str, there: bool) {
        let over = {
            let mut missing = self.missing.lock().unwrap();
            if there {
                missing.remove(session);
                false
            } else {
                let since = *missing.entry(session.to_string()).or_insert_with(Instant::now);
                since.elapsed() >= MISSING
            }
        };
        if over {
            self.remove(session).await;
        }
    }

    /// The session is over: its views end, and its HTML goes, but what a fork of it has.
    pub async fn remove(&self, session: &str) {
        self.missing.lock().unwrap().remove(session);
        let tx = {
            let mut runs = self.runs.lock().unwrap();
            self.store.forget(session);
            runs.remove(session)
        };
        if let Some(tx) = tx {
            end(tx, true).await;
        }
    }

    /// gasho-daemon ends: no Chromium stays.
    pub async fn stop_all(&self) {
        let runs: Vec<_> = self.runs.lock().unwrap().drain().map(|(_, tx)| tx).collect();
        let all = futures_util::future::join_all(runs.into_iter().map(|tx| end(tx, false)));
        if tokio::time::timeout(STOP_WAIT, all).await.is_err() {
            log!("reply html: a Chromium took too long to end");
        }
    }
}

async fn end(tx: mpsc::UnboundedSender<Msg>, over: bool) {
    let (done, ended) = oneshot::channel();
    if tx.send(Msg::End { over, done }).is_ok() {
        let _ = ended.await;
    }
}

/// What ReplyHtmls::put gave.
pub struct Put {
    /// To be put in the reply, alone on a line.
    pub line: String,
    /// The titles of the pages.
    pub pages: Vec<String>,
}
