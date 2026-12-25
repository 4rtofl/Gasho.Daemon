// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A tab as gasho-daemon keeps it. It outlives the Chromium it is shown in: one that ended, or was let go while nobody
// watched, is started again, and the tab opens its address again once somebody looks at it.
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    BrowserConsoleEntry, BrowserConsoleEntryLevel as Level, BrowserInput, BrowserPageErrorKind as Kind, BrowserRect,
    BrowserTab, BrowserTabError, Int,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::address;
use super::cdp::Cdp;
use super::input;
use super::page::{Page, SCRIPT, TELL, WORLD};
use super::view::{Frame, Size};
use crate::util::now_ms;

/// What a page never opens, though something in it asks: failed as it is asked for. Chromium itself refuses a page's
/// links and redirects to these; this holds whatever way they are asked for.
const BLOCKED: &[&str] = &[
    "file:*",
    "chrome:*",
    "chrome-untrusted:*",
    "chrome-extension:*",
    "devtools:*",
    "ftp:*",
];

/// The quality of the pictures, and the part of the fineness asked for: the first, then lower ones for a page whose
/// pictures are too large to send.
pub const LEVELS: &[(i64, f64)] = &[(80, 1.0), (55, 1.0), (35, 1.0), (35, 0.5), (25, 0.25)];

/// How long the first picture may take before they are begun again; twice as long each time.
const RECAST: Duration = Duration::from_millis(500);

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

/// Chromium's side of a tab.
pub struct Target {
    pub id: String,
    pub session: String,
    pub cdp: Arc<Cdp>,
    /// What is done to it with the mouse and the keys.
    pub input: mpsc::UnboundedSender<BrowserInput>,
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
    console: VecDeque<BrowserConsoleEntry>,
    pub size: Size,
    /// Its place in LEVELS.
    pub level: usize,
    pub latest: Option<Arc<Frame>>,
    /// Who last pressed something in it.
    pub touched: Option<(String, Instant)>,
    /// A text field of it has the focus, and where its caret is.
    pub field: Option<Option<BrowserRect>>,
    pub list: Option<List>,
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
            field: None,
            list: None,
        }
    }

    /// The address it shows or is on its way to.
    pub fn address(&self) -> &str {
        self.going.as_deref().unwrap_or(&self.at)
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
        });
        let blocked: Vec<Value> = BLOCKED.iter().map(|p| json!({ "urlPattern": p })).collect();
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
            ("Fetch.enable", json!({ "patterns": blocked })),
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
    /// the page changes; they are taken from it at once, or the last of a row would not come.
    pub fn cast(&mut self, watched: bool) {
        self.set_viewport();
        let want = (watched && !self.crashed && !self.at.is_empty()).then_some((self.size, self.level));
        let Some(t) = &mut self.target else { return };
        if t.cast == want {
            return;
        }
        let before = std::mem::replace(&mut t.cast, want);
        t.recasts = 0;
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

    /// Takes a picture that came.
    pub fn show(&mut self, frame: Frame) {
        if let Some(t) = &mut self.target {
            t.recast = None;
        }
        self.latest = Some(Arc::new(frame));
    }

    /// Begins again if no picture has come when one should have.
    pub fn recast(&mut self, now: Instant) {
        if let Some(t) = &mut self.target
            && t.recast.is_some_and(|at| at <= now)
        {
            t.recasts += 1;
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
        self.errors = 0;
        self.title.clear();
        self.field = None;
    }

    pub fn log(&mut self, level: Level, text: &str, source: Option<String>) {
        if level == Level::Error {
            self.errors += 1;
        }
        if self.console.len() == CONSOLE {
            self.console.pop_front();
        }
        self.console.push_back(BrowserConsoleEntry {
            at: Int(now_ms()),
            level,
            source: source.map(|s| clip(&s, CONSOLE_SOURCE)),
            text: clip(text, CONSOLE_TEXT),
        });
    }

    /// The Console as an app is told it: without the oldest where all of it would be too much, which the first entry
    /// then says.
    pub fn console(&self) -> Vec<BrowserConsoleEntry> {
        let written = |e: &BrowserConsoleEntry| {
            CONSOLE_ENTRY + super::written(&e.text) + e.source.as_deref().map_or(0, super::written)
        };
        let mut bytes = 0;
        let fits = self.console.iter().rev().take_while(|e| {
            bytes += written(e);
            bytes <= CONSOLE_TOLD
        });
        let left_out = self.console.len() - fits.count();
        let last = left_out.checked_sub(1).and_then(|n| self.console.get(n));
        let says = last.map(|e| BrowserConsoleEntry {
            at: e.at,
            level: Level::Info,
            source: None,
            text: format!("これより古い {left_out} 件は、長すぎるため省きました。"),
        });
        says.into_iter()
            .chain(self.console.iter().skip(left_out).cloned())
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
        match method {
            "Runtime.consoleAPICalled" => {
                let words: Vec<String> = p["args"].as_array().into_iter().flatten().map(word).collect();
                self.log(
                    level(&p["type"]),
                    &words.join(" "),
                    place(&p["stackTrace"]["callFrames"][0]),
                );
            }
            "Runtime.exceptionThrown" => {
                let d = &p["exceptionDetails"];
                let text = d["exception"]["description"].as_str().or(d["text"].as_str());
                self.log(Level::Error, text.unwrap_or_default(), place(d));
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
