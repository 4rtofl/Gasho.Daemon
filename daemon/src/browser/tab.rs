// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A tab as gasho-daemon keeps it. It outlives the Chromium it is shown in: one that ended, or was let go while nobody
// watched, is started again, and the tab opens its address again once somebody looks at it.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    BrowserConsoleEntry, BrowserConsoleEntryLevel as Level, BrowserPageErrorKind as Kind, BrowserRect, BrowserTab,
    BrowserTabError, Int,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::address;
use super::cdp::Cdp;
use super::input::{self, Step};
use super::page::{Page, SCRIPT, TELL, WORLD};
use super::view::{Frame, Size};
use crate::util::now_ms;

/// The quality of the pictures, and the part of the fineness asked for: the first, then lower ones for a page whose
/// pictures are too large to send.
pub const LEVELS: &[(i64, f64)] = &[(80, 1.0), (55, 1.0), (35, 1.0), (35, 0.5), (25, 0.25)];

/// How long the first picture may take before they are begun again; twice as long each time.
const RECAST: Duration = Duration::from_millis(500);

/// How many pictures Chromium has on their way at most: it drops what it draws while so many wait to be taken, tells
/// nothing of it, and gives the next only when the page changes again.
const ON_THEIR_WAY: u32 = 3;
/// How long none has come after such a row, when it is looked whether the last one was dropped. A caret blinks faster:
/// its pictures, which never end, are left alone.
const LULL: Duration = Duration::from_millis(600);

/// What a page asks for longer than this is not waited for: it may be a stream.
const FLIGHT: Duration = Duration::from_secs(3);
const SETTLE_WAIT: Duration = Duration::from_secs(10);

const CONSOLE: usize = 200;
const CONSOLE_TEXT: usize = 2000;
const CONSOLE_SOURCE: usize = 500;
/// The most bytes of the Console that an app is told (written), and those of an entry besides its texts.
const CONSOLE_TOLD: usize = 900_000;
const CONSOLE_ENTRY: usize = 100;
const TITLE: usize = 300;

/// The list of a <select> that is open in an app, which the page does not show.
pub struct List {
    /// The app's name for it.
    pub id: String,
    /// The view whose press opened it.
    pub view: String,
    /// Its document (an iframe's too), and its number there.
    pub page: Page,
    pub n: i64,
    /// Which of the choices cannot be chosen.
    pub disabled: Vec<bool>,
}

/// A document that Chromium holds until it is told whether the tab may go there.
pub struct Paused {
    /// Chromium's name for it.
    pub request: String,
    /// It is held for the whole browser (Run::hold_documents), not for the tab: so it is answered there.
    pub whole: bool,
    pub site: String,
    /// The question (leave.rs) that decides.
    pub question: String,
}

/// Chromium's side of a tab.
pub struct Target {
    pub id: String,
    pub session: String,
    pub cdp: Arc<Cdp>,
    /// What is done to it with the mouse and the keys.
    pub input: mpsc::UnboundedSender<Step>,
    /// Its first document has answered. Sent to a page before that, a busy Chromium loses what it is to tell of the
    /// page, or the page's process ends.
    pub ready: bool,
    /// The viewport it was given.
    viewport: Option<(i64, i64)>,
    /// The world of page.js in the document it shows.
    pub world: Option<i64>,
    /// How its pictures are taken while they are.
    cast: Option<(Size, usize)>,
    /// When to begin again if none has come by then, and how often that was done.
    pub recast: Option<Instant>,
    recasts: u32,
    /// How many have come since it was begun.
    row: u32,
    /// How often it was begun without the picture that Chromium gives as it begins. On a slow machine that comes after
    /// it was begun again, and then one comes of each.
    begun: u32,
}

pub struct Tab {
    pub id: String,
    pub target: Option<Target>,
    /// Chromium was asked for its target, and its ID once it is told.
    pub creating: bool,
    pub made: Option<String>,
    /// The address it shows ("" for an empty tab), and the one it was told to go to.
    pub at: String,
    pub going: Option<String>,
    /// Counts the times it was told to go somewhere: an answer about an earlier one is late.
    pub trip: u64,
    pub title: String,
    pub loading: bool,
    pub back: bool,
    pub forward: bool,
    pub error: Option<BrowserTabError>,
    /// The page's process ended.
    pub crashed: bool,
    /// It is on its way out of a page that it may not show: the reason stays.
    pub put_back: bool,
    /// The last document that failed: its loader and Chromium's name for why.
    pub failure: Option<(String, String)>,
    errors: i64,
    /// Each with the site of the document it is of; None: Chromium's own words, or not known to be another's.
    console: VecDeque<(Option<String>, BrowserConsoleEntry)>,
    /// The site of each world of the page's scripts.
    origins: HashMap<i64, String>,
    pub size: Size,
    /// Its place in LEVELS.
    pub level: usize,
    pub latest: Option<Arc<Frame>>,
    /// Who last pressed something in it.
    pub touched: Option<(String, Instant)>,
    /// When the person last did something in it: more than to move the mouse over it.
    pub used: Option<Instant>,
    /// When its page last asked for a window beside it, and whether that was the agent's doing.
    pub window: Option<(Instant, bool)>,
    /// A text field of it has the focus, and where its caret is.
    pub field: Option<Option<BrowserRect>>,
    pub list: Option<List>,
    /// An agent operates it: the documents it is to go to are held (run/agent.rs).
    pub led: bool,
    pub paused: Option<Paused>,
    /// The sites that the person let the agent see while the tab is there.
    pub once: Vec<String>,
    /// No person asked for it: a page or an agent opened it.
    pub unasked: bool,
    /// What the agent did in a page opened it.
    pub agents: bool,
    /// What the page has asked for by itself and not got yet.
    flights: HashMap<String, Instant>,
}

fn clip(s: &str, most: usize) -> String {
    s.chars().take(most).collect()
}

impl Tab {
    pub fn new(id: String, size: Size) -> Tab {
        Tab {
            id,
            target: None,
            creating: false,
            made: None,
            at: String::new(),
            going: None,
            trip: 0,
            title: String::new(),
            loading: false,
            back: false,
            forward: false,
            error: None,
            crashed: false,
            put_back: false,
            failure: None,
            errors: 0,
            console: VecDeque::new(),
            size,
            level: 0,
            latest: None,
            touched: None,
            used: None,
            window: None,
            field: None,
            list: None,
            led: false,
            paused: None,
            once: Vec::new(),
            unasked: false,
            agents: false,
            flights: HashMap::new(),
            origins: HashMap::new(),
        }
    }

    /// The world of page.js in the document it shows.
    pub fn world(&self) -> Option<i64> {
        self.target.as_ref()?.world
    }

    /// An agent begins to operate it, or it is the person's again.
    pub fn lead(&mut self, led: bool) {
        if std::mem::replace(&mut self.led, led) != led {
            // Neither is held: a document that a site's own worker gives, and one that was made ready beforehand.
            self.tell("Network.setBypassServiceWorker", json!({ "bypass": led }));
            self.tell("Page.setPrerenderingAllowed", json!({ "isAllowed": !led }));
            self.guard();
        }
    }

    /// Has Chromium hold what the tab may not open, and, once an agent operates it, each document it is to show.
    fn guard(&self) {
        let blocked = address::BLOCKED.iter();
        let mut held: Vec<Value> = blocked.map(|b| json!({ "urlPattern": format!("{b}*") })).collect();
        if self.led {
            held.push(json!({ "urlPattern": "*", "resourceType": "Document" }));
        }
        self.tell("Fetch.enable", json!({ "patterns": held }));
    }

    /// Lets the document that is held come, or not.
    pub fn resume(&mut self, comes: bool) {
        let Some(p) = self.paused.take() else { return };
        // The page that is there stays if it does not.
        self.answer(p.whole, &p.request, (!comes).then_some("Aborted"));
    }

    /// Answers about a request that Chromium holds, for the `whole` browser or for the tab. `refused`: why it fails.
    pub fn answer(&self, whole: bool, request: &str, refused: Option<&str>) {
        let Some(t) = &self.target else { return };
        answer(&t.cdp, (!whole).then_some(&*t.session), request, refused);
    }

    /// The sites it is at or about to be: the others that the person let the agent see once are over.
    pub fn sites(&mut self) -> Vec<String> {
        let paused = self.paused.as_ref().map(|p| p.site.clone());
        let sites: Vec<String> = address::site(&self.at).into_iter().chain(paused).collect();
        self.once.retain(|s| sites.contains(s));
        sites
    }

    /// What a page asks for with a script, or needs to run (Network.requestWillBeSent), and whether it came.
    pub fn on_flight(&mut self, method: &str, p: &Value) {
        let Some(id) = p["requestId"].as_str() else { return };
        if method != "Network.requestWillBeSent" {
            self.flights.remove(id);
        } else if self.led && matches!(p["type"].as_str(), Some("Fetch" | "XHR" | "Script" | "Stylesheet")) {
            self.flights.insert(id.into(), Instant::now());
        }
    }

    pub fn flies(&self) -> bool {
        self.flights.values().any(|t| t.elapsed() < FLIGHT)
    }

    /// A world of the page's scripts was made (Runtime.executionContextCreated's `context`).
    pub fn on_world(&mut self, context: &Value) {
        if let (Some(id), Some(origin)) = (context["id"].as_i64(), context["origin"].as_str()) {
            self.origins.insert(id, address::site(origin).unwrap_or_default());
        }
    }

    pub fn world_ends(&mut self, id: Option<i64>) {
        match id {
            Some(id) => {
                self.origins.remove(&id);
            }
            None => self.origins.clear(),
        }
    }

    /// The address it shows or is on its way to.
    pub fn address(&self) -> &str {
        self.going.as_deref().unwrap_or(&self.at)
    }

    /// Neither did the person open it, nor has it shown anything.
    pub fn is_unasked(&self) -> bool {
        self.unasked && self.at.is_empty()
    }

    pub fn info(&self) -> BrowserTab {
        let yes = |b: bool| b.then_some(true);
        BrowserTab {
            can_back: yes(self.back),
            can_forward: yes(self.forward),
            error: self.error.clone(),
            errors: Int(self.errors),
            id: self.id.clone(),
            loading: yes(self.loading),
            title: self.title.clone(),
            url: address::told(self.address()),
        }
    }

    pub fn fail(&mut self, (kind, text): (Kind, String)) {
        self.error = Some(BrowserTabError { kind, text });
    }

    pub fn set_title(&mut self, title: &str) {
        self.title = clip(title, TITLE);
    }

    /// Asks Chromium about it without waiting.
    pub fn tell(&self, method: &str, params: Value) {
        if let Some(t) = &self.target {
            t.cdp.tell(Some(&t.session), method, params);
        }
    }

    /// Whether it may be told to go somewhere now.
    pub fn ready(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.ready)
    }

    /// The document it shows, for page.rs; None while it shows none.
    pub fn page(&self) -> Option<Page> {
        let t = self.target.as_ref()?;
        Some(Page {
            cdp: t.cdp.clone(),
            session: t.session.clone(),
            world: t.world?,
        })
    }

    /// Takes the target that Chromium made for it, or for a window that a page opened. The target may be waiting to be
    /// told to run: until then it answers nothing, so nothing is waited for here.
    pub fn take(&mut self, cdp: Arc<Cdp>, id: String, session: String) {
        self.creating = false;
        self.made = None;
        self.target = Some(Target {
            input: input::queue(cdp.clone(), session.clone()),
            ready: false,
            id,
            session,
            cdp,
            viewport: None,
            world: None,
            cast: None,
            recast: None,
            recasts: 0,
            row: 0,
            begun: 0,
        });
        for (method, params) in [
            ("Page.enable", json!({})),
            ("Runtime.enable", json!({})),
            ("Log.enable", json!({})),
            ("Inspector.enable", json!({})),
            // Only whether documents come: their bodies are not kept.
            (
                "Network.enable",
                json!({ "maxTotalBufferSize": 0, "maxResourceBufferSize": 0 }),
            ),
            ("Page.setInterceptFileChooserDialog", json!({ "enabled": true })),
            // Each tab is watched as if it were in front.
            ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
            (
                "Runtime.addBinding",
                json!({ "name": TELL, "executionContextName": WORLD }),
            ),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": SCRIPT, "worldName": WORLD, "runImmediately": true }),
            ),
        ] {
            self.tell(method, params);
        }
        if std::mem::take(&mut self.led) {
            self.lead(true);
        } else {
            self.guard();
        }
        self.set_viewport();
        self.tell("Runtime.runIfWaitingForDebugger", json!({}));
    }

    /// Chromium is gone, or its target is: what is left is what opens it again.
    pub fn lose(&mut self) {
        self.target = None;
        self.creating = false;
        self.made = None;
        self.latest = None;
        self.field = None;
        self.list = None;
        self.failure = None;
        self.paused = None;
        self.flights.clear();
        self.origins.clear();
        (self.loading, self.back, self.forward) = (false, false, false);
        (self.crashed, self.put_back) = (false, false);
    }

    fn set_viewport(&mut self) {
        let size = (self.size.width, self.size.height);
        let Some(t) = &mut self.target else { return };
        if t.viewport == Some(size) {
            return;
        }
        t.viewport = Some(size);
        self.tell(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": size.0, "height": size.1, "deviceScaleFactor": 0, "mobile": false }),
        );
    }

    /// Has the pictures taken while it is `watched`, of its size. Chromium gives one as it starts, then one each time
    /// the page changes. They are taken from it at once; the last of a row may be dropped all the same (`show`).
    pub fn cast(&mut self, watched: bool) {
        self.set_viewport();
        let want = (watched && !self.crashed && !self.at.is_empty()).then_some((self.size, self.level));
        let Some(t) = &mut self.target else { return };
        if t.cast == want {
            return;
        }
        let before = std::mem::replace(&mut t.cast, want);
        (t.recasts, t.row, t.begun) = (0, 0, 0);
        self.latest = None;
        if before.is_some() {
            self.tell("Page.stopScreencast", json!({}));
        }
        self.start_cast();
    }

    /// Begins to take the pictures. For a document that has only just come, Chromium may refuse, or give none until the
    /// page changes: `recast` is when to look again.
    fn start_cast(&mut self) {
        let Some(t) = &mut self.target else { return };
        t.recast = t.cast.map(|_| Instant::now() + RECAST * (1 << t.recasts.min(4)));
        if let Some((size, level)) = t.cast {
            t.begun += 1;
            let (quality, part) = LEVELS[level];
            // Chromium draws with process::FINENESS: no picture is finer.
            let scale = size.scale.min(super::process::FINENESS) * part;
            let px = |css: i64| (css as f64 * scale).round() as i64;
            self.tell(
                "Page.startScreencast",
                json!({ "format": "jpeg", "quality": quality, "maxWidth": px(size.width), "maxHeight": px(size.height) }),
            );
        }
    }

    /// Takes a picture that came. After a row in which Chromium may have dropped the last, `recast` is when to look.
    pub fn show(&mut self, frame: Frame) {
        let mut as_begun = false;
        if let Some(t) = &mut self.target {
            as_begun = t.begun > 0;
            t.begun = t.begun.saturating_sub(1);
            t.row += 1;
            t.recast = (t.row >= ON_THEIR_WAY).then(|| Instant::now() + LULL);
        }
        // None was dropped: what the views have is the last.
        if as_begun && self.latest.as_ref().is_some_and(|l| l.is_as(&frame)) {
            return;
        }
        self.latest = Some(Arc::new(frame));
    }

    /// Begins again if no picture has come when one should have, or the last of a row may have been dropped: Chromium
    /// gives the page as it is when it begins.
    pub fn recast(&mut self, now: Instant) {
        if let Some(t) = &mut self.target
            && t.recast.is_some_and(|at| at <= now)
        {
            if t.row > 0 {
                (t.recasts, t.row) = (0, 0);
            } else {
                t.recasts += 1;
            }
            self.tell("Page.stopScreencast", json!({}));
            self.start_cast();
        }
    }

    pub fn casts(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.cast.is_some())
    }

    /// After its process ended, a new one knows nothing of what the one before was told.
    pub fn recovered(&mut self) {
        self.crashed = false;
        if let Some(t) = &mut self.target {
            (t.viewport, t.cast, t.recast) = (None, None, None);
        }
    }

    /// Smaller pictures, once one was too large; false when there are none.
    pub fn coarser(&mut self) -> bool {
        let can = self.level + 1 < LEVELS.len();
        self.level += usize::from(can);
        can
    }

    /// Another document begins: what was told of the one before goes. Known by its world, whose making comes before
    /// anything the document tells.
    pub fn begins(&mut self) {
        self.console.clear();
        self.flights.clear();
        self.errors = 0;
        self.title.clear();
        self.field = None;
    }

    pub fn log(&mut self, level: Level, text: &str, source: Option<String>) {
        self.log_of(None, level, text, source);
    }

    /// Keeps a line of the console, of a document of the site `of`.
    pub fn log_of(&mut self, of: Option<String>, level: Level, text: &str, source: Option<String>) {
        if level == Level::Error {
            self.errors += 1;
        }
        if self.console.len() == CONSOLE {
            self.console.pop_front();
        }
        let entry = BrowserConsoleEntry {
            at: Int(now_ms()),
            level,
            source: source.map(|s| clip(&s, CONSOLE_SOURCE)),
            text: clip(text, CONSOLE_TEXT),
        };
        self.console.push_back((of, entry));
    }

    /// The Console as an app is told it: without the oldest where all of it would be too much, which the first entry
    /// then says.
    pub fn console(&self) -> Vec<BrowserConsoleEntry> {
        let written = |e: &BrowserConsoleEntry| {
            CONSOLE_ENTRY + super::written(&e.text) + e.source.as_deref().map_or(0, super::written)
        };
        let mut bytes = 0;
        let fits = self.console.iter().rev().take_while(|(_, e)| {
            bytes += written(e);
            bytes <= CONSOLE_TOLD
        });
        let left_out = self.console.len() - fits.count();
        let last = left_out.checked_sub(1).and_then(|n| self.console.get(n));
        let says = last.map(|(_, e)| BrowserConsoleEntry {
            at: e.at,
            level: Level::Info,
            source: None,
            text: format!("これより古い {left_out} 件は、長すぎるため省きました。"),
        });
        says.into_iter()
            .chain(self.console.iter().skip(left_out).map(|(_, e)| e.clone()))
            .collect()
    }

    /// The console without the lines of documents of sites that are not `open`. Chromium's own words do not say whose
    /// they are, and may name what such a document asked for: its addresses are told as a record has them.
    pub fn console_for(&self, open: impl Fn(&str) -> bool) -> Vec<BrowserConsoleEntry> {
        let seen = self.console.iter().filter(|(of, _)| of.as_deref().is_none_or(&open));
        seen.map(|(of, e)| {
            let mut e = e.clone();
            if of.is_none() {
                e.text = address::hush(&e.text, &open);
                e.source = e.source.map(|s| address::hush(&s, &open));
            }
            e
        })
        .collect()
    }

    /// What the page wrote, or Chromium about it (Runtime.consoleAPICalled, Runtime.exceptionThrown, Log.entryAdded).
    pub fn on_console(&mut self, method: &str, p: &Value) {
        let level = |name: &Value| match name.as_str() {
            Some("error" | "assert") => Level::Error,
            Some("warning") => Level::Warning,
            _ => Level::Info,
        };
        // The line's number is counted from 0.
        let place = |v: &Value| {
            let url = v["url"].as_str().filter(|u| !u.is_empty())?;
            Some(match v["lineNumber"].as_i64() {
                Some(n) => format!("{url}:{}", n + 1),
                None => url.to_string(),
            })
        };
        // One whose document is not known any more is nobody's.
        let of = |world: &Value| {
            let world = world.as_i64()?;
            Some(self.origins.get(&world).cloned().unwrap_or_default())
        };
        match method {
            "Runtime.consoleAPICalled" => {
                let of = of(&p["executionContextId"]);
                let words: Vec<String> = p["args"].as_array().into_iter().flatten().map(word).collect();
                self.log_of(
                    of,
                    level(&p["type"]),
                    &words.join(" "),
                    place(&p["stackTrace"]["callFrames"][0]),
                );
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let text = d["exception"]["description"].as_str().or(d["text"].as_str());
                let of = of(&d["executionContextId"]).or_else(|| address::site(d["url"].as_str()?));
                self.log_of(of, Level::Error, text.unwrap_or_default(), place(d));
            }
            _ => {
                let e = &p["entry"];
                self.log(level(&e["level"]), e["text"].as_str().unwrap_or_default(), place(e));
            }
        }
    }

    /// The main frame shows another document. True when that is one it may not show: it is put back to an empty page.
    pub fn arrived(&mut self, frame: &Value) -> bool {
        let text = |k: &str| frame[k].as_str().unwrap_or_default();
        let url = format!("{}{}", text("url"), text("urlFragment"));
        self.going = None;
        if self.crashed {
            self.recovered();
        }
        let kept = std::mem::take(&mut self.put_back);
        if let Some(wanted) = frame["unreachableUrl"].as_str() {
            self.at = wanted.to_string();
            self.begins();
            if !address::is_web(wanted) {
                self.failure = None;
                self.fail((Kind::Blocked, address::ONLY_WEB.into()));
                return false;
            }
            match self.failure.take().filter(|(loader, _)| loader == text("loaderId")) {
                Some((_, why)) => self.fail(address::why(&why)),
                None if self.error.is_none() => self.fail(address::why("FAILED")),
                None => {}
            }
            return false;
        }
        if address::is_web(&url) {
            self.at = url;
            self.error = None;
            return false;
        }
        self.at.clear();
        if url.starts_with("about:blank") {
            if !kept {
                self.error = None;
            }
            return false;
        }
        self.put_back = true;
        self.fail((Kind::Blocked, address::ONLY_WEB.into()));
        self.tell("Page.navigate", json!({ "url": "about:blank" }));
        true
    }
}

/// Lets a request that Chromium holds go on, or fail. `session`: the tab's that it is held for; None: the browser's.
pub fn answer(cdp: &Cdp, session: Option<&str>, request: &str, refused: Option<&str>) {
    match refused {
        None => cdp.tell(session, "Fetch.continueRequest", json!({ "requestId": request })),
        Some(why) => {
            let refused = json!({ "requestId": request, "errorReason": why });
            cdp.tell(session, "Fetch.failRequest", refused);
        }
    }
}

/// Waits until the first document of a target answers, whatever it says.
pub async fn settled(cdp: &Cdp, session: &str) {
    let ask = json!({ "expression": "1" });
    let _ = cdp
        .call_within(SETTLE_WAIT, Some(session), "Runtime.evaluate", ask)
        .await;
}

/// The history of a tab. While another document takes the place of the one before, Chromium refuses to tell it.
pub async fn history(cdp: &Cdp, session: &str) -> Option<Value> {
    for _ in 0..30 {
        if let Ok(h) = cdp.call(Some(session), "Page.getNavigationHistory", json!({})).await {
            return Some(h);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// An argument of the console's functions, as text.
fn word(v: &Value) -> String {
    match &v["value"] {
        Value::String(s) => s.clone(),
        Value::Null => ["unserializableValue", "description"]
            .iter()
            .find_map(|k| v[k].as_str())
            .or(v["subtype"].as_str())
            .or(v["type"].as_str())
            .unwrap_or_default()
            .to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests;
