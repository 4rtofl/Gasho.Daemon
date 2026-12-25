// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The agent's part of a browser's task: which tab its tools operate, whether the person has taken it over, and which
// sites it may see (../leave.rs). ../agent.rs asks for each step here, so the person's word always comes first.
//
// The tab that the agent operates is `led`: each document that it is about to go to is held before anything is asked of
// its server, whoever in the page sent it there, until it is known that the agent may see the site. A tab that the
// person drives goes wherever they take it. A window that what the agent did opens is held likewise, from its first
// document on: some begin to load before gasho-daemon can say anything to them, so the whole browser holds documents
// once an agent is there (hold_documents).
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gasho_protocol::{
    BrowserAgent, BrowserAgentState, BrowserConsoleEntry, BrowserCursorAction, BrowserInput, DaemonToHub, HubToDaemon,
    HubToDaemonTo, Int, PermissionDecision,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::super::address;
use super::super::input::{Step, Typing};
use super::super::leave::{Allowed, Answered, Given, May};
use super::super::read::Doc;
use super::super::tab::{self, Paused, Tab};
use super::super::view::Size;
use super::{PRESSED, Run, Status, TABS};

/// How long the agent has the tab after its last tool, and how long a person's hold on it outlives their view.
const LAPSE: Duration = Duration::from_secs(30);
/// The viewport of a tab that nobody has looked at.
const SIZE: (i64, i64) = (1280, 800);
const TAKEN: &str = "エージェントが操作しています。操作を代わると、使えます。";

/// A step of a tool.
pub enum Ask {
    /// A call begins. Err: why it cannot.
    Begin {
        want: Want,
        reply: oneshot::Sender<Result<Begun, String>>,
    },
    Look {
        tab: String,
        reply: oneshot::Sender<Result<Box<Seen>, Over>>,
    },
    /// Whether the agent may see this site in the tab: the person is asked if nobody has said.
    May {
        tab: String,
        site: String,
        reply: oneshot::Sender<(May, Allowed)>,
    },
    Go {
        tab: String,
        url: String,
    },
    /// The agent goes on in a tab that the page opened.
    Follow {
        tab: String,
    },
    /// Tells the apps what comes next, after `wait`; answered with whether anybody sees it.
    Cursor {
        action: BrowserCursorAction,
        at: Option<(f64, f64)>,
        name: Option<String>,
        wait: Duration,
        reply: oneshot::Sender<bool>,
    },
    /// Does something to the document `world` of the tab.
    Act {
        tab: String,
        world: i64,
        deed: Deed,
        reply: oneshot::Sender<Acted>,
    },
    Console {
        tab: String,
        reply: oneshot::Sender<Vec<BrowserConsoleEntry>>,
    },
    /// The call waits no more for the answer to this question.
    Late {
        id: String,
    },
    End,
}

pub enum Begun {
    /// The agent operates this tab now.
    In(String),
    /// The person has the agent's tab, this one: the call may begin once it is given back.
    Held(String),
}

#[derive(Clone)]
pub enum Want {
    /// This tab; None: the one that the agent was in, or that was looked at last.
    Tab(Option<String>),
    /// A tab to open something in.
    Open { new_tab: bool },
}

pub enum Deed {
    Input(Vec<BrowserInput>),
    /// Types or presses, one input after the other, for as long as each goes where the agent may type and press
    /// (input::Typing). Told how far it came: input::Typed.
    Type {
        doc: Doc,
        inputs: Vec<BrowserInput>,
    },
    /// Chooses in a <select> (page.js's pick).
    Pick {
        object: String,
        options: Vec<String>,
    },
}

pub enum Acted {
    /// The person has the tab, or it shows another document.
    Not,
    /// Told once it has reached the page.
    Goes(oneshot::Receiver<Value>),
}

/// Why there is nothing to look at.
pub enum Over {
    Turn,
    Tab,
    Browser(String),
}

/// The agent's tab as it is now.
pub struct Seen {
    pub held: bool,
    pub ready: bool,
    pub loading: bool,
    /// The page has asked for something that has not come yet.
    pub flights: bool,
    /// The question that is open, and its site.
    pub asking: Option<(String, String)>,
    /// Where the person did not let it go since the call began, and their words.
    pub refused: Option<(String, Option<String>)>,
    pub error: Option<String>,
    pub doc: Option<Doc>,
    /// A tab that the page opened since the call began.
    pub popup: Option<String>,
    pub at: String,
    pub title: String,
    pub name: String,
    pub tabs: Vec<String>,
    pub width: i64,
}

/// A person's hold on the agent's tab.
struct Hold {
    view: String,
    /// When that view went.
    alone: Option<Instant>,
}

struct Cursor {
    tab: String,
    action: BrowserCursorAction,
    at: Option<(f64, f64)>,
    name: Option<String>,
}

/// An agent that operates the browser.
pub struct Agent {
    pub tab: String,
    held: Option<Hold>,
    /// Whether what it has begun to type may go on: not once the person has the tab, or the agent is gone.
    goes_on: Arc<AtomicBool>,
    /// A call is at work.
    busy: bool,
    /// When the last one ended.
    last: Instant,
    cursor: Option<Cursor>,
    refused: Option<(String, Option<String>)>,
    popup: Option<String>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.goes_on.store(false, Ordering::Relaxed);
    }
}

/// What comes of the person's answer to a question.
pub type AnswerReply = oneshot::Sender<Result<Answered, String>>;

impl Run {
    pub(super) fn agent_state(&self) -> Option<BrowserAgent> {
        self.agent.as_ref().map(|a| BrowserAgent {
            state: match a.held {
                Some(_) => BrowserAgentState::Held,
                None => BrowserAgentState::Acting,
            },
            tab: a.tab.clone(),
        })
    }

    /// The agent has this tab, and the person has not taken it over.
    pub(super) fn acts_in(&self, tab: &str) -> bool {
        self.agent.as_ref().is_some_and(|a| a.held.is_none() && a.tab == tab)
    }

    /// When the agent's hold on the tab, or the person's, ends by itself.
    pub(super) fn agent_due(&self) -> Option<Instant> {
        let a = self.agent.as_ref()?;
        match &a.held {
            // Until it is given back: only a view that went leaves nobody to do that.
            Some(h) => h.alone.map(|t| t + LAPSE),
            None => (!a.busy).then_some(a.last + LAPSE),
        }
    }

    pub(super) fn agent_lapses(&mut self) {
        match self.agent.as_mut() {
            Some(a) if a.held.is_some() => self.given_back(),
            Some(_) => self.agent_leaves(),
            None => {}
        }
    }

    /// The person gives the tab back.
    fn given_back(&mut self) {
        let Some(a) = &mut self.agent else { return };
        a.held = None;
        a.goes_on = Arc::new(AtomicBool::new(true));
        a.last = Instant::now();
        a.cursor = None;
        let tab = a.tab.clone();
        self.takes_over(&tab);
        self.changed();
    }

    /// The person drives a tab that is not the agent's now: it goes wherever they take it.
    pub(super) fn person_drives(&mut self, tab: &str) {
        let theirs = self.agent.as_ref().is_none_or(|a| a.tab != tab);
        let Some(t) = self.tab_mut(tab) else { return };
        t.agents = false;
        if theirs {
            t.lead(false);
        }
    }

    /// The agent operates it no more.
    pub(super) fn agent_leaves(&mut self) {
        if self.agent.take().is_some() {
            for t in &mut self.tabs {
                t.lead(false);
            }
            self.changed();
            self.tend_all();
        }
    }

    /// The agent's turn ended, or was cut off.
    pub(super) fn turn_over(&mut self) {
        self.leave.turn_over();
        if self.agent.as_ref().is_some_and(|a| a.busy) {
            // Nobody waits for the answers any more.
            self.leave.give_up();
            for t in &mut self.tabs {
                if t.paused.as_ref().is_some_and(|p| !self.leave.has(&p.question)) {
                    t.resume(false);
                }
            }
        }
        self.agent_leaves();
    }

    /// The view went: a hold of its is let go after a while, unless another view takes it over.
    pub(super) fn hold_loses(&mut self, view: Option<&str>) {
        if let Some(h) = self.agent.as_mut().and_then(|a| a.held.as_mut())
            && view.is_none_or(|v| v == h.view)
        {
            h.alone.get_or_insert_with(Instant::now);
        }
    }

    pub(super) fn control(&mut self, view: String, to: HubToDaemonTo) {
        let Some(a) = &mut self.agent else { return };
        match to {
            HubToDaemonTo::User => {
                a.held = Some(Hold { view, alone: None });
                std::mem::take(&mut a.goes_on).store(false, Ordering::Relaxed);
            }
            HubToDaemonTo::Agent => self.given_back(),
            HubToDaemonTo::Unrecognized => {}
        }
        self.changed();
    }

    /// Whether what a view asks is to be left undone, as the agent has the tab. Inputs are dropped without a word.
    pub(super) fn kept_from(&self, view: &str, m: &HubToDaemon) -> bool {
        use HubToDaemon as H;
        let (tab, message) = match m {
            H::BrowserInput { tab, .. } => (tab, None),
            H::BrowserTabClose { tab, .. } => (tab, Some("browser.tab.close")),
            H::BrowserNavigate { tab, .. } => (tab, Some("browser.navigate")),
            H::BrowserHistory { tab, .. } => (tab, Some("browser.history")),
            H::BrowserDataClear { request_id, .. } => {
                let acting = self.agent.as_ref().is_some_and(|a| a.held.is_none());
                if acting {
                    self.send(DaemonToHub::BrowserDataCleared {
                        error: Some(TAKEN.into()),
                        request_id: request_id.clone(),
                        view: view.into(),
                    });
                }
                return acting;
            }
            _ => return false,
        };
        let kept = self.acts_in(tab);
        if let Some(message) = message.filter(|_| kept) {
            self.refuse(view, message, TAKEN);
        }
        kept
    }

    /// Tells a view that has just opened where the agent's cursor is.
    pub(super) fn recall_cursor(&self, view: &str) {
        if let Some(c) = self.agent.as_ref().and_then(|a| a.cursor.as_ref()) {
            self.send_cursor(view, c, Duration::ZERO);
        }
    }

    fn send_cursor(&self, view: &str, c: &Cursor, wait: Duration) {
        self.send(DaemonToHub::BrowserCursor {
            action: c.action,
            in_ms: Int(wait.as_millis() as i64),
            name: c.name.clone(),
            tab: c.tab.clone(),
            view: view.into(),
            x: c.at.map(|a| a.0),
            y: c.at.map(|a| a.1),
        });
    }

    /// A tab is gone.
    pub(super) fn agent_loses(&mut self, tab: &str) {
        self.leave.moved(tab, &[]);
        if self.last_led.as_deref() == Some(tab) {
            self.last_led = None;
        }
        if let Some(a) = &mut self.agent {
            a.popup.take_if(|p| *p == tab);
            if a.tab == tab {
                self.agent_leaves();
            }
        }
    }

    /// From now on nothing but the agent's tools operates the tab: what the person had begun there is ended.
    fn takes_over(&mut self, tab: &str) {
        self.close_lists(|t, _| t == tab);
        if let Some(t) = self.tab_mut(tab) {
            t.touched = None;
            t.lead(true);
            if let Some(target) = &t.target {
                let _ = target.input.send(Step::Release);
            }
        }
    }

    /// The person does something in the tab, or did just now.
    fn in_use_by_person(&self, tab: &str) -> bool {
        let t = self.tab(tab).filter(|t| !t.address().is_empty());
        t.and_then(|t| t.used).is_some_and(|at| at.elapsed() < LAPSE)
    }

    /// The agent goes to a tab: those who look on go with it, unless they look at another than it was in. When it
    /// begins, those stay whose tab the person is at work in: the state tells them which tab the agent has.
    fn agent_goes(&mut self, tab: &str) {
        self.hold_documents();
        let before = self.agent.as_ref().map(|a| a.tab.clone());
        let follow = self.views.iter().filter(|(_, v)| match &before {
            None => v.tab.as_ref().is_none_or(|t| !self.in_use_by_person(t)),
            Some(b) => v.tab.as_ref() == Some(b),
        });
        let follow: Vec<String> = follow.map(|(id, _)| id.clone()).collect();
        match &mut self.agent {
            Some(a) => a.tab = tab.into(),
            None => {
                self.agent = Some(Agent {
                    tab: tab.into(),
                    held: None,
                    goes_on: Arc::new(AtomicBool::new(true)),
                    busy: true,
                    last: Instant::now(),
                    cursor: None,
                    refused: None,
                    popup: None,
                });
            }
        }
        self.last_led = Some(tab.into());
        if self.acts_in(tab) {
            self.takes_over(tab);
        }
        for view in follow {
            if self.views[&view].tab.as_deref() != Some(tab) {
                self.look(&view, tab);
                self.deliver(&view);
            }
        }
        self.tend(tab);
        self.changed();
    }

    pub(super) fn on_ask(&mut self, ask: Ask) {
        match ask {
            Ask::Begin { want, reply } => {
                let _ = reply.send(self.begin_call(want));
            }
            Ask::Look { tab, reply } => {
                let _ = reply.send(self.see(&tab).map(Box::new));
            }
            Ask::May { tab, site, reply } => {
                let once = self.tab(&tab).map(|t| t.once.clone()).unwrap_or_default();
                let may = self.leave.may(&site, &tab, &once);
                let _ = reply.send((may, self.leave.allowed(&once)));
            }
            Ask::Go { tab, url } => self.go(&tab, url),
            Ask::Follow { tab } => {
                if let Some(a) = &mut self.agent {
                    a.popup = None;
                }
                if self.agent.is_some() && self.tab(&tab).is_some() {
                    self.agent_goes(&tab);
                }
            }
            Ask::Cursor {
                action,
                at,
                name,
                wait,
                reply,
            } => {
                let seen = self.views.values().any(|v| v.shown);
                if let Some(a) = &mut self.agent {
                    let cursor = Cursor {
                        tab: a.tab.clone(),
                        action,
                        at,
                        name,
                    };
                    a.cursor = Some(cursor);
                }
                // The app drops one of another tab than the state's.
                if self.state_due.is_some() {
                    self.send_states();
                }
                if let Some(c) = self.agent.as_ref().and_then(|a| a.cursor.as_ref()) {
                    for view in self.views.keys() {
                        self.send_cursor(view, c, wait);
                    }
                }
                let _ = reply.send(seen);
            }
            Ask::Act {
                tab,
                world,
                deed,
                reply,
            } => {
                let acted = self.act(&tab, world, deed).map_or(Acted::Not, Acted::Goes);
                let _ = reply.send(acted);
            }
            Ask::Console { tab, reply } => {
                let entries = self.tab(&tab).map(|t| {
                    let allowed = self.leave.allowed(&t.once);
                    t.console_for(|site| allowed.has(site))
                });
                let _ = reply.send(entries.unwrap_or_default());
            }
            Ask::Late { id } => self.leave.late(&id),
            Ask::End => {
                let Some(a) = &mut self.agent else { return };
                a.busy = false;
                a.last = Instant::now();
                // Opened for a site that the person did not let it go to: the call has been told.
                let vain = a.refused.is_some() && a.held.is_none();
                let tab = a.tab.clone();
                if vain && self.tab(&tab).is_some_and(Tab::is_unasked) {
                    self.close_tab(&tab);
                }
            }
        }
    }

    fn begin_call(&mut self, want: Want) -> Result<Begun, String> {
        if let Some(a) = self.agent.as_ref().filter(|a| a.held.is_some()) {
            return Ok(Begun::Held(a.tab.clone()));
        }
        match &self.status {
            Status::Installing(_) => {
                return Err("Chromium を取ってきている途中です。少し待ってから、もう一度呼びます。".into());
            }
            Status::Resting | Status::Missing(_) | Status::Failed(_) => self.begin(),
            Status::Starting | Status::Ready => {}
        }
        let there = |id: &String| self.tabs.iter().any(|t| t.id == *id);
        let last = self.last_led.clone().filter(there);
        let tab = match want {
            Want::Tab(Some(id)) if there(&id) => id,
            Want::Tab(Some(_)) => {
                return Err("その id のタブは、もうありません。tab を省くと、いま操作しているタブになります。".into());
            }
            Want::Tab(None) => {
                let looked_at = self.last_tab.clone().filter(there);
                let first = self.tabs.first().map(|t| t.id.clone());
                last.or(looked_at)
                    .or(first)
                    .ok_or("開いているタブがありません。browser_open でページを開きます。")?
            }
            Want::Open { new_tab } => {
                let empty = self.tabs.iter().find(|t| t.address().is_empty() && !t.creating);
                let empty = empty.map(|t| t.id.clone());
                match last.or(empty).filter(|_| !new_tab) {
                    Some(id) => id,
                    None if self.tabs.len() >= TABS => {
                        return Err(format!(
                            "1 つのセッションで開けるタブは {TABS} までです。newTab を付けずに、いまのタブで開きます。"
                        ));
                    }
                    None => {
                        let size = self.tabs.first().map_or(Size::new(SIZE.0, SIZE.1, 1.0), |t| t.size);
                        let id = self.add_tab(size, None);
                        if let Some(t) = self.tab_mut(&id) {
                            t.unasked = true;
                        }
                        id
                    }
                }
            }
        };
        self.agent_goes(&tab);
        if let Some(a) = &mut self.agent {
            a.busy = true;
            a.refused = None;
            a.popup = None;
        }
        // Leave given for one time is for as long as the tab is there. What was asked before is waited for again.
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
            let paused = t.paused.as_ref().map(|p| p.site.clone());
            let at = address::site(&t.at);
            t.once
                .retain(|s| Some(s) == at.as_ref() || Some(s) == paused.as_ref() || t.loading);
            if let Some(p) = &t.paused {
                self.leave.again(&p.question);
            }
        }
        Ok(Begun::In(tab))
    }

    fn see(&mut self, tab: &str) -> Result<Seen, Over> {
        let (ready, broken) = match &self.status {
            Status::Ready => (true, None),
            Status::Starting | Status::Resting => (false, None),
            Status::Installing(_) => (false, None),
            Status::Failed(e) => (false, Some(e.clone())),
            Status::Missing(_) => (
                false,
                Some("この working server に、使える Chromium がありません。Gasho のブラウザーのパネルを開くと入れられると、利用者に伝えます。".to_string()),
            ),
        };
        if let Some(why) = broken {
            return Err(Over::Browser(why));
        }
        let Some(t) = self.tab(tab) else {
            return Err(Over::Tab);
        };
        let Some(a) = &self.agent else {
            return Err(Over::Turn);
        };
        let doc = t.target.as_ref().zip(t.world()).map(|(target, main)| Doc {
            cdp: target.cdp.clone(),
            session: target.session.clone(),
            main,
            allowed: self.leave.allowed(&t.once),
        });
        Ok(Seen {
            held: a.held.is_some(),
            ready,
            loading: t.loading || t.going.is_some() || t.creating,
            flights: t.flies(),
            asking: self.leave.asking(),
            refused: a.refused.clone(),
            error: t.error.as_ref().map(|e| e.text.clone()),
            doc,
            popup: a.popup.clone().filter(|p| self.tab(p).is_some()),
            at: t.address().to_string(),
            title: t.title.clone(),
            name: t.id.clone(),
            tabs: self.tabs.iter().map(|t| t.id.clone()).collect(),
            width: t.size.width,
        })
    }

    fn act(&mut self, tab: &str, world: i64, deed: Deed) -> Option<oneshot::Receiver<Value>> {
        if !self.acts_in(tab) {
            return None;
        }
        if self.tab(tab)?.world() != Some(world) {
            return None;
        }
        self.pressed = Some((tab.into(), Instant::now()));
        let goes_on = self.agent.as_ref()?.goes_on.clone();
        let target = self.tab(tab)?.target.as_ref()?;
        let (tx, rx) = oneshot::channel();
        match deed {
            Deed::Input(steps) => {
                for i in steps {
                    let _ = target.input.send(Step::Input(i));
                }
                let (reached, done) = oneshot::channel();
                let _ = target.input.send(Step::Reached(reached));
                tokio::spawn(async move {
                    if done.await.is_ok() {
                        let _ = tx.send(Value::Null);
                    }
                });
            }
            Deed::Type { doc, inputs } => {
                let (done, typed) = oneshot::channel();
                let typing = Typing {
                    doc,
                    inputs,
                    goes_on,
                    done,
                };
                let _ = target.input.send(Step::Type(Box::new(typing)));
                tokio::spawn(async move {
                    if let Ok(t) = typed.await {
                        let _ = tx.send(json!({ "sent": t.sent, "shut": t.shut }));
                    }
                });
            }
            Deed::Pick { object, options } => {
                let (cdp, session) = (target.cdp.clone(), target.session.clone());
                let params = json!({ "objectId": object, "returnByValue": true, "arguments": [{ "value": options }],
                    "functionDeclaration": "function (options) { return gasho.pick(this, options); }" });
                tokio::spawn(async move {
                    let r = cdp.call(Some(&session), "Runtime.callFunctionOn", params).await;
                    let _ = tx.send(r.unwrap_or_default()["result"]["value"].take());
                });
            }
        }
        Some(rx)
    }

    // --- Where a led tab goes ---

    /// From now on this Chromium holds each document of any tab. Only so is one held of a window that Chromium begins
    /// to load as it makes it: by the time that the window is told of, its request may be on its way.
    pub(super) fn hold_documents(&mut self) {
        if let Some(r) = self.running.as_mut().filter(|r| !r.holds) {
            r.holds = true;
            let documents = json!({ "patterns": [{ "urlPattern": "*", "resourceType": "Document" }] });
            r.chromium.cdp.tell(None, "Fetch.enable", documents);
        }
    }

    /// The whole browser holds a document: a tab's, one of a window whose tab is not known yet, or an iframe's. The
    /// target of a page is always told of before.
    pub(super) fn on_document(&mut self, p: &Value) {
        let (Some(frame), Some(request)) = (p["frameId"].as_str(), p["requestId"].as_str()) else {
            return;
        };
        let of = |t: &&Tab| t.target.as_ref().is_some_and(|t| t.id == frame);
        if let Some(id) = self.tabs.iter().find(of).map(|t| t.id.clone()) {
            return self.on_paused(&id, p, true);
        }
        if let Some(u) = self.unclaimed.get_mut(frame) {
            u.paused = Some(p.clone());
            return;
        }
        let Some(r) = &self.running else { return };
        // Of a tab that was closed; or what an iframe shows, which is not asked about: read.rs keeps it from the agent.
        let refused = r.others.contains(frame).then_some("Aborted");
        tab::answer(&r.chromium.cdp, None, request, refused);
    }

    /// Whether what a page does now comes of what the agent did in it.
    fn is_agents_doing(&self, tab: &str) -> bool {
        let Some(t) = self.tab(tab) else { return false };
        let just = |(p, at): &(String, Instant)| p == tab && at.elapsed() < PRESSED;
        (t.led && self.agent.as_ref().is_some_and(|a| a.held.is_none()))
            || (t.touched.is_none() && self.pressed.as_ref().is_some_and(just))
    }

    /// The page of a tab asks for a window beside it.
    pub(super) fn asks_window(&mut self, id: &str) {
        let agents = self.is_agents_doing(id);
        if let Some(t) = self.tab_mut(id) {
            // One of the person's right after does not hide the agent's.
            let before = t.window.filter(|(at, a)| *a && at.elapsed() < PRESSED);
            t.window = before.or(Some((Instant::now(), agents)));
        }
    }

    /// Whose a window is that Chromium does not tell the opener of (one opened with the middle button, or with Ctrl or
    /// Shift held): the tab that the agent opened it from. None: a person's page asked for it, or no agent is there.
    /// While it is not known, it is the agent's, so that the person is asked.
    pub(super) fn agents_window(&self) -> Option<&Tab> {
        let asked = |t: &&Tab| t.window.filter(|(at, _)| at.elapsed() < PRESSED);
        let from = |agents: bool| self.tabs.iter().find(|t| asked(t).is_some_and(|w| w.1 == agents));
        if let Some(t) = from(true) {
            return Some(t);
        }
        if from(false).is_some() {
            return None;
        }
        let acting = self.agent.as_ref().filter(|a| a.held.is_none()).map(|a| &a.tab);
        let just = self.pressed.as_ref().filter(|(_, at)| at.elapsed() < PRESSED);
        let id = acting.or_else(|| just.map(|(tab, _)| tab))?;
        self.tab(id).filter(|t| self.is_agents_doing(&t.id))
    }

    /// Chromium holds a request until it is told what to do with it: anything that no page may open, and each document
    /// of a tab that is led. `whole`: it holds it for the whole browser, not for the tab.
    pub(super) fn on_paused(&mut self, id: &str, p: &Value, whole: bool) {
        let Some(request) = p["requestId"].as_str().map(str::to_string) else {
            return;
        };
        let url = p["request"]["url"].as_str().unwrap_or_default().to_string();
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if address::is_blocked(&url) {
            return t.answer(whole, &request, Some("BlockedByClient"));
        }
        // What an iframe shows is not asked about: read.rs keeps it from the agent.
        let main = t.target.as_ref().is_some_and(|t| p["frameId"] == t.id.as_str());
        if !main {
            return t.answer(whole, &request, None);
        }
        // It takes the place of the one before.
        let before = t.paused.take();
        let acting = self.agent.as_ref().is_some_and(|a| a.held.is_none());
        // One that the agent opened is its own until it shows something, though its turn has just ended.
        let just = self.pressed.as_ref().is_some_and(|(_, at)| at.elapsed() < PRESSED);
        let opened = t.agents && t.at.is_empty() && (self.agent.is_some() || just);
        let site = address::site(&url);
        let may = match &site {
            // The agent is gone: there is nobody to ask for.
            Some(site) if opened && self.agent.is_none() && !self.leave.allowed(&t.once).has(site) => May::No(None),
            Some(site) if opened || (t.led && acting) => self.leave.may(site, id, &t.once),
            _ => May::Yes,
        };
        let asked = match &may {
            May::Asked(q) => Some(q.clone()),
            _ => None,
        };
        if let Some(b) = before.filter(|b| Some(&b.question) != asked.as_ref()) {
            self.leave.withdraw(&b.question);
        }
        t.paused = Some(Paused {
            request,
            whole,
            site: site.unwrap_or_default(),
            question: asked.clone().unwrap_or_default(),
        });
        match may {
            May::Asked(_) => {}
            May::Yes => t.resume(true),
            May::No(words) => self.turn_away(id, words),
        }
    }

    /// The tab does not go where it was to. One that has never shown anything, and that nobody asked for, closes: the
    /// one that the agent is in, once its call has heard of it (Ask::End).
    fn turn_away(&mut self, id: &str, words: Option<String>) {
        let Some(t) = self.tab_mut(id) else { return };
        let Some(p) = &t.paused else { return };
        let site = p.site.clone();
        t.resume(false);
        t.loading = false;
        t.going = None;
        let mut unasked = t.is_unasked();
        if let Some(a) = &mut self.agent {
            a.refused = Some((site, words));
            unasked &= !(a.busy && a.tab == id);
        }
        if unasked {
            self.close_tab(id);
        }
        self.changed();
    }

    /// The person's answer to a question of the agent's.
    pub(super) fn on_answer(
        &mut self,
        id: &str,
        decision: PermissionDecision,
        message: Option<String>,
        reply: AnswerReply,
    ) {
        let answered = self.leave.answer(id, decision, message);
        if let Ok(a) = &answered {
            for (question, tab) in &a.of {
                let Some(t) = self.tab_mut(tab) else { continue };
                if a.given == Given::Once {
                    t.once.push(a.site.clone());
                }
                if t.paused.as_ref().is_none_or(|p| p.question != *question) {
                    continue;
                }
                match &a.given {
                    Given::Denied(words) => self.turn_away(tab, words.clone()),
                    _ => t.resume(true),
                }
            }
        }
        let _ = reply.send(answered);
    }

    /// A page of a tab opened another tab.
    pub(super) fn agent_opens(&mut self, opener: &str, tab: &str) {
        let led = self.tab(opener).is_some_and(|t| t.led);
        let agents = self.is_agents_doing(opener);
        if let Some(t) = self.tab_mut(tab) {
            t.unasked = true;
            t.agents = agents;
            if led {
                t.lead(true);
            }
        }
        if let Some(a) = self.agent.as_mut().filter(|a| a.busy && a.tab == opener) {
            a.popup = Some(tab.into());
        }
    }
}
