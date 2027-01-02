// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The browsers with a real Chromium, as an app uses them: messages in, messages out. The numbers are those of the
// conditions of 4rtofl/Gasho.Daemon#429. In CI the machine must have a Chromium; elsewhere, without one, the tests that
// need it say so and pass.
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

use gasho_protocol::{
    BrowserAgent, BrowserConsoleEntryLevel as Level, BrowserElement, BrowserMarkRect, BrowserPageErrorKind as Kind,
    BrowserPort, BrowserSelectList, BrowserStatus as Status, BrowserTab, Int,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::util::write_program;

mod agent;

/// How long anything may take on a busy machine.
const WAIT: Duration = Duration::from_secs(60);
/// How long nothing is to come.
const QUIET: Duration = Duration::from_millis(1200);

/// A web server on this machine. Each path gives a page or a redirect; what was asked for is kept.
struct Site {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
}

fn site(pages: &[(&str, &str)]) -> Site {
    let pages: HashMap<String, String> = pages.iter().map(|(p, b)| (p.to_string(), b.to_string())).collect();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    std::thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let (pages, seen) = (pages.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut lines = BufReader::new(&c).lines().map_while(Result::ok);
                let Some(first) = lines.next() else { return };
                let _ = lines.by_ref().take_while(|l| !l.is_empty()).count();
                let path = first.split(' ').nth(1).unwrap_or("/").to_string();
                let page = pages.get(&path);
                seen.lock().unwrap().push(path);
                let head = match page.and_then(|b| b.strip_prefix("-> ")) {
                    Some(to) => format!("302 Found\r\nlocation: {to}"),
                    None if page.is_some() => "200 OK\r\ncontent-type: text/html; charset=utf-8".into(),
                    None => "404 Not Found\r\ncontent-type: text/plain".into(),
                };
                let body = page.map_or("", String::as_str);
                let length = body.len();
                let _ = write!(
                    &c,
                    "HTTP/1.1 {head}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
                );
            });
        }
    });
    Site { url, asked }
}

/// The Chromium of this machine; None, outside CI, when there is none.
pub fn program() -> Option<PathBuf> {
    let found = chromium::find(Path::new("/nonexistent"));
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI has no Chromium to test with");
        eprintln!("skipped: no Chromium on this machine");
    }
    found
}

#[derive(Clone, Debug, PartialEq)]
struct Picture {
    tab: String,
    seq: i64,
    size: (i64, i64),
    css: (f64, f64),
    marks: Option<Vec<BrowserMarkRect>>,
    data: String,
}

#[derive(Clone, Debug)]
struct State {
    status: Status,
    tabs: Vec<BrowserTab>,
    tab: Option<String>,
    error: Option<String>,
    agent: Option<BrowserAgent>,
}

impl State {
    /// The tab the view shows.
    fn shown(&self) -> &BrowserTab {
        self.tabs.iter().find(|t| Some(&t.id) == self.tab.as_ref()).unwrap()
    }
}

/// The browsers, and an app that opens views on them. It acknowledges each picture, but those of the view `late`.
struct Rig {
    browsers: Arc<Browsers>,
    got: UnboundedReceiver<DaemonToHub>,
    late: Option<&'static str>,
    /// The last state of each view.
    states: HashMap<String, State>,
    /// The last picture of the view `v`.
    last: Option<Picture>,
    /// Every address any tab ever had.
    addresses: Vec<String>,
    find: Arc<Mutex<Option<PathBuf>>>,
    dir: tempfile::TempDir,
    _permit: Option<tokio::sync::SemaphorePermit<'static>>,
}

impl Rig {
    fn over(program: Option<PathBuf>, download: Option<Download>) -> Rig {
        Rig::on(program, download, || false)
    }

    /// `barred`: Source's.
    fn on(program: Option<PathBuf>, download: Option<Download>, barred: fn() -> bool) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let (tx, got) = mpsc::unbounded_channel();
        let find = Arc::new(Mutex::new(program));
        let (found, wanted) = (find.clone(), download.clone());
        let source = Source {
            find: Box::new(move |dir| {
                let named = found.lock().unwrap().clone();
                named.or_else(|| chromium::downloaded(dir, wanted.as_ref()?))
            }),
            download,
            barred,
        };
        let env = std::env::vars()
            .filter(|(k, _)| ["PATH", "HOME", "TMPDIR"].contains(&k.as_str()))
            // The order of a date's fields.
            .chain([("LANG".to_string(), "en_US.UTF-8".to_string())])
            .collect();
        let browsers = Browsers::with(
            dir.path().join("browser"),
            env,
            source,
            Arc::new(move |m| {
                let _ = tx.send(m);
            }),
            Arc::new(|| 0),
            Arc::new(|| {}),
        );
        Rig {
            browsers: Arc::new(browsers),
            got,
            late: None,
            states: HashMap::new(),
            last: None,
            addresses: Vec::new(),
            find,
            dir,
            _permit: None,
        }
    }

    /// With this machine's Chromium. A few run at a time.
    async fn new() -> Option<Rig> {
        static RUNNING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
        let mut rig = Rig::over(Some(program()?), None);
        rig._permit = RUNNING.acquire().await.ok();
        Some(rig)
    }

    /// Opens the view `v` of the session `s` at `url`, 800 by 600, and waits until the page has come.
    async fn page(url: String) -> Option<Rig> {
        let mut rig = Rig::new().await?;
        rig.open("v", "s", Some(url)).await;
        rig.loaded("v").await;
        Some(rig)
    }

    /// Has the Chromium that is started from now on run with `switch` too.
    fn run_with(&self, switch: &str) {
        let mut find = self.find.lock().unwrap();
        let chromium = find.as_ref().unwrap().display();
        let program = self.dir.path().join("chromium-with");
        write_program(&program, &format!("#!/bin/sh\nexec '{chromium}' {switch} \"$@\"\n"));
        *find = Some(program);
    }

    fn message(&self, v: Value) {
        let m: HubToDaemon = serde_json::from_value(v).unwrap();
        assert_eq!(self.browsers.on_message(m), None);
    }

    /// A message `browser.<kind>` of the view, with `more`.
    fn ask(&self, view: &str, kind: &str, more: Value) {
        let mut m = json!({ "type": format!("browser.{kind}"), "view": view });
        for (k, v) in more.as_object().unwrap() {
            m[k] = v.clone();
        }
        self.message(m);
    }

    fn input(&self, view: &str, input: Value) {
        let tab = self.states[view].tab.clone();
        self.ask(view, "input", json!({ "tab": tab, "input": input }));
    }

    fn click(&self, x: i32, y: i32) {
        for action in ["move", "down", "up"] {
            self.input(
                "v",
                json!({ "type": "mouse", "action": action, "x": x, "y": y, "button": "left" }),
            );
        }
    }

    fn key(&self, key: &str, code: &str, text: Option<&str>, modifiers: &[&str]) {
        let mut down = json!({ "type": "key", "action": "down", "key": key, "code": code, "modifiers": modifiers });
        if let Some(t) = text {
            down["text"] = t.into();
        }
        self.input("v", down);
        self.input("v", json!({ "type": "key", "action": "up", "key": key, "code": code }));
    }

    /// The first message, of those from now on, that `f` takes.
    async fn until<T>(&mut self, what: &str, mut f: impl FnMut(&DaemonToHub) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        loop {
            let m = tokio::time::timeout_at(end, self.got.recv()).await;
            let m = m
                .unwrap_or_else(|_| panic!("never came: {what}; the states: {:?}", self.states))
                .unwrap();
            self.note(&m);
            if let Some(found) = f(&m) {
                return found;
            }
        }
    }

    fn note(&mut self, m: &DaemonToHub) {
        if let Some(p) = picture_of("v", m) {
            self.last = Some(p);
        }
        match m {
            DaemonToHub::BrowserFrame { seq, view, .. } if self.late != Some(view.as_str()) => {
                self.ask(view, "frame.ack", json!({ "seq": seq.0 }));
            }
            DaemonToHub::BrowserState {
                agent,
                error,
                status,
                tab,
                tabs,
                view,
                ..
            } => {
                self.addresses.extend(tabs.iter().map(|t| t.url.clone()));
                let state = State {
                    status: *status,
                    tabs: tabs.clone(),
                    tab: tab.clone(),
                    error: error.clone(),
                    agent: agent.clone(),
                };
                self.states.insert(view.clone(), state);
            }
            _ => {}
        }
    }

    async fn open(&mut self, view: &str, session: &str, url: Option<String>) {
        self.browsers.open(view.into(), session, (800, 600, 1.0), url);
        let error = self
            .until("browser.opened", |m| match m {
                DaemonToHub::BrowserOpened { error, view: v, .. } if v == view => Some(error.clone()),
                _ => None,
            })
            .await;
        assert_eq!(error, None);
    }

    /// Waits for a state of the view that `f` takes; the last one counts.
    async fn state(&mut self, view: &str, what: &str, f: impl Fn(&State) -> bool) -> State {
        if let Some(s) = self.states.get(view).filter(|s| f(s)) {
            return s.clone();
        }
        let view = view.to_string();
        let end = Instant::now() + WAIT;
        loop {
            let m = tokio::time::timeout_at(end, self.got.recv()).await;
            let m = m
                .unwrap_or_else(|_| panic!("never came: {what}; the states: {:?}", self.states))
                .unwrap();
            self.note(&m);
            if let Some(s) = self.states.get(&view).filter(|s| f(s)) {
                return s.clone();
            }
        }
    }

    async fn title(&mut self, title: &str) {
        self.state("v", title, |s| s.shown().title == title).await;
    }

    async fn loaded(&mut self, view: &str) {
        let there = |s: &State| {
            let t = s.shown();
            s.status == Status::Ready && t.loading.is_none() && !t.title.is_empty()
        };
        self.state(view, "the page", there).await;
    }

    async fn picture(&mut self, what: &str, f: impl Fn(&Picture) -> bool) -> Picture {
        self.until(what, |m| picture_of("v", m).filter(|p| f(p))).await
    }

    /// The pictures of the view that come until none has for a while. (One comes at each blink of a caret: never while
    /// a field has the focus.)
    async fn settle(&mut self) -> Vec<Picture> {
        let mut out = Vec::new();
        let end = Instant::now() + WAIT;
        while let Ok(Some(m)) = tokio::time::timeout(QUIET, self.got.recv()).await {
            assert!(Instant::now() < end, "it never settles; the last: {m:?}");
            self.note(&m);
            out.extend(picture_of("v", &m));
        }
        out
    }

    /// The last picture of the view `v`, once `f` has taken one, be it one that came already, and none has come for a
    /// while.
    async fn settled(&mut self, what: &str, f: impl Fn(&Picture) -> bool) -> Picture {
        if !self.last.as_ref().is_some_and(&f) {
            self.picture(what, f).await;
        }
        self.settle().await;
        self.last.clone().unwrap()
    }

    async fn element(&mut self, x: i32, y: i32) -> BrowserElement {
        let tab = self.states["v"].tab.clone();
        self.ask(
            "v",
            "element.get",
            json!({ "requestId": "e", "tab": tab, "x": x, "y": y }),
        );
        self.until("browser.element", |m| match m {
            DaemonToHub::BrowserElement { element, error, .. } => {
                assert_eq!(*error, None);
                Some(element.clone())
            }
            _ => None,
        })
        .await
        .expect("no element")
    }

    async fn selection(&mut self) -> (String, bool) {
        let tab = self.states["v"].tab.clone();
        self.ask("v", "selection.get", json!({ "requestId": "s", "tab": tab }));
        self.until("browser.selection", |m| match m {
            DaemonToHub::BrowserSelection {
                error, text, truncated, ..
            } => {
                assert_eq!(*error, None);
                Some((text.clone(), truncated.is_some()))
            }
            _ => None,
        })
        .await
    }

    /// The next list of a <select> that is told of: its view, its ID, and the list unless it closed.
    async fn list(&mut self) -> (String, String, Option<BrowserSelectList>) {
        self.until("browser.select", |m| match m {
            DaemonToHub::BrowserSelect { id, list, view, .. } => Some((view.clone(), id.clone(), list.clone())),
            _ => None,
        })
        .await
    }

    /// Clicks at a place, and gives the ID and the list that opens for it.
    async fn opened(&mut self, x: i32, y: i32) -> (String, BrowserSelectList) {
        self.click(x, y);
        let (view, id, list) = self.list().await;
        assert_eq!(view, "v");
        (id, list.expect("closed"))
    }

    fn choose(&self, id: &str, selected: Option<&[i64]>) {
        let mut m = json!({ "tab": self.states["v"].tab, "id": id });
        if let Some(s) = selected {
            m["selected"] = json!(s);
        }
        self.ask("v", "select.choose", m);
    }

    async fn console(&mut self) -> Vec<(Level, String)> {
        let tab = self.states["v"].tab.clone();
        self.ask("v", "console.get", json!({ "requestId": "c", "tab": tab }));
        self.until("browser.console", |m| match m {
            DaemonToHub::BrowserConsole { entries, .. } => {
                Some(entries.iter().map(|e| (e.level, e.text.clone())).collect())
            }
            _ => None,
        })
        .await
    }

    /// The process group of the session's Chromium.
    fn group(&self, session: &str) -> i32 {
        let key = self.browsers.sessions.lock().unwrap()[session].key.unwrap();
        self.browsers.ctx.slots.lock().unwrap()[&key].group.unwrap()
    }

    fn folder(&self, session: &str) -> PathBuf {
        self.browsers.sessions.lock().unwrap()[session].folder.clone()
    }
}

fn picture_of(of: &str, m: &DaemonToHub) -> Option<Picture> {
    match m {
        DaemonToHub::BrowserFrame {
            css_height,
            css_width,
            data,
            height,
            marks,
            seq,
            tab,
            view,
            width,
            ..
        } if view == of => Some(Picture {
            tab: tab.clone(),
            seq: seq.0,
            size: (width.0, height.0),
            css: (*css_width, *css_height),
            marks: marks.clone(),
            data: data.clone(),
        }),
        _ => None,
    }
}

fn runs(group: i32) -> bool {
    // SAFETY: only asks.
    unsafe { libc::kill(-group, 0) == 0 }
}

/// A page whose button and field are at places the tests know.
const FORM: &str = r#"<!doctype html><title>form</title><style>* { margin: 0 } .at { position: absolute; left: 10px; width: 200px; height: 40px }</style>
<button class="at go" style="top: 10px" onclick="document.title = 'clicked'; document.body.style.background = 'red'">Go on</button>
<input class="at" style="top: 100px" aria-label="Name" oninput="document.title = 'typed ' + this.value">
<input class="at" style="top: 200px" type="password" value="hunter2">
<p class="at" style="top: 300px">hello 世界</p>"#;

// 1
#[tokio::test]
async fn a_page_is_shown_and_changes_as_it_is_clicked_and_typed_in() {
    let s = site(&[("/", FORM)]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let shown = rig.states["v"].shown().clone();
    assert_eq!((shown.url, shown.title.as_str()), (format!("{}/", s.url), "form"));
    rig.ask("v", "show", json!({ "shown": true }));
    rig.picture("the page", |_| true).await;
    let before = rig.settled("the page", |_| true).await;
    rig.click(50, 20);
    rig.title("clicked").await;
    // It may come before the title does.
    let after = rig.settled("the change", |p| p.data != before.data).await;
    assert!(after.seq > before.seq && after.data != before.data);

    rig.click(50, 120);
    rig.key("a", "KeyA", Some("a"), &[]);
    rig.title("typed a").await;
    // A composition, replaced as it goes and then settled, between two keys.
    rig.input(
        "v",
        json!({ "type": "compose", "text": "にほ", "selectionStart": 2, "selectionEnd": 2 }),
    );
    rig.title("typed aにほ").await;
    rig.input("v", json!({ "type": "text", "text": "日本" }));
    rig.key("b", "KeyB", Some("b"), &[]);
    rig.title("typed a日本b").await;
    // One that is given up leaves nothing.
    rig.input(
        "v",
        json!({ "type": "compose", "text": "ご", "selectionStart": 1, "selectionEnd": 1 }),
    );
    rig.input(
        "v",
        json!({ "type": "compose", "text": "", "selectionStart": 0, "selectionEnd": 0 }),
    );
    rig.key("Backspace", "Backspace", None, &[]);
    rig.title("typed a日本").await;
    let logged = crate::util::LOGGED.lock().unwrap().join("\n");
    assert!(!logged.contains("日本b") && !logged.contains(&s.url));
}

/// Changes at each frame, full of text, until the mouse is pressed: it is empty from then on.
const MOVING: &str = r#"<!doctype html><title>moving</title><body style="margin: 0; height: 600px"><p id="n"></p><script>
    let i = 0, moves = true;
    addEventListener("mousedown", () => { moves = false; });
    const step = () => {
        if (!moves) return n.remove();
        n.textContent = `${++i} `.repeat(600);
        requestAnimationFrame(step);
    };
    step();</script>"#;

// 2
#[tokio::test]
async fn nothing_is_sent_while_nobody_watches_nor_while_nothing_changes() {
    let s = site(&[("/", MOVING), ("/still", FORM)]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    for _ in 0..5 {
        rig.picture("a moving page", |_| true).await;
    }
    rig.ask("v", "show", json!({ "shown": false }));
    // Those on their way.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(m) = rig.got.try_recv() {
        rig.note(&m);
    }
    assert_eq!(rig.settle().await, []);

    let tab = rig.states["v"].tab.clone();
    rig.ask(
        "v",
        "navigate",
        json!({ "tab": tab, "url": format!("{}/still", s.url) }),
    );
    rig.title("form").await;
    assert_eq!(rig.settle().await, []);
    // Shown again: one picture, though the page did not change, and then nothing.
    rig.ask("v", "show", json!({ "shown": true }));
    rig.picture("the page shown again", |_| true).await;
    rig.settle().await;
    assert_eq!(rig.settle().await, []);
    rig.ask("v", "show", json!({ "shown": true }));
    rig.picture("the same once more", |_| true).await;
    assert_eq!(rig.settle().await, []);
    // Closed: nothing more, not even the state.
    rig.ask("v", "close", json!({}));
    tokio::time::sleep(Duration::from_millis(300)).await;
    while rig.got.try_recv().is_ok() {}
    assert!(tokio::time::timeout(QUIET, rig.got.recv()).await.is_err());
}

// 3
#[tokio::test]
async fn late_acknowledgements_thin_the_pictures_and_the_last_one_arrives() {
    let s = site(&[("/", MOVING)]);
    let Some(mut rig) = Rig::new().await else { return };
    // Told by its size: some 4,000 characters, and 80,000 and more with the text.
    let empty = |p: &Picture| p.data.len() < 30_000;
    rig.late = Some("v");
    rig.open("v", "s", Some(format!("{}/", s.url))).await;
    let mut pictures = Vec::new();
    while pictures.len() < 3 {
        pictures.push(rig.picture("three pictures", |_| true).await);
    }
    // The page goes on changing, however slowly this machine draws it, as another view of the tab is shown: this one is
    // sent no fourth, nor the page as it is at last.
    rig.browsers.open("w".into(), "s", (800, 600, 1.0), None);
    for _ in 0..5 {
        rig.until("the page that goes on, in the other view", |m| {
            pictures.extend(picture_of("v", m));
            picture_of("w", m).filter(|p| !empty(p))
        })
        .await;
    }
    rig.click(400, 300);
    rig.until("the page as it is at last, in the other view", |m| {
        pictures.extend(picture_of("v", m));
        picture_of("w", m).filter(empty)
    })
    .await;
    pictures.extend(rig.settle().await);
    let seqs: Vec<i64> = pictures.iter().map(|p| p.seq).collect();
    assert_eq!(seqs, [1, 2, 3]);
    // Acknowledged at last: the page as it is now comes, once.
    rig.late = None;
    rig.ask("v", "frame.ack", json!({ "seq": 3 }));
    let last = rig.picture("the page as it is now", |_| true).await;
    assert_eq!(rig.settle().await, []);
    assert!(empty(&last));
    assert_ne!(last.data, pictures[2].data);
    rig.ask("v", "show", json!({ "shown": true }));
    let again = rig.picture("the same once more", |_| true).await;
    assert_eq!(rig.settle().await, []);
    assert_eq!(again.data, last.data);
}

/// As MOVING, each of its frames drawn for `DRAWS` ms; it goes on for a while once the mouse is pressed.
const MOVING_ON: &str = r#"<!doctype html><title>moving</title><body style="margin: 0; height: 600px"><p id="n"></p><script>
    let i = 0, moves = true;
    addEventListener("mousedown", () => { document.title = "pressed"; setTimeout(() => { moves = false; }, 1500); });
    const step = () => {
        if (!moves) return n.remove();
        n.textContent = `${++i} `.repeat(600);
        for (const end = performance.now() + DRAWS; performance.now() < end;);
        requestAnimationFrame(step);
    };
    step();</script>"#;

// 4rtofl/Gasho.Daemon#670: Chromium drops what it draws while three of its pictures wait to be taken, and tells
// nothing of it: the page as it was at last never came.
#[tokio::test]
async fn the_last_picture_arrives_though_those_before_it_were_taken_late_however_fast_the_page_is_drawn() {
    let (fast, slow) = (MOVING_ON.replace("DRAWS", "0"), MOVING_ON.replace("DRAWS", "80"));
    let s = site(&[("/fast", fast.as_str()), ("/slow", slow.as_str())]);
    let Some(mut rig) = Rig::page(format!("{}/fast", s.url)).await else {
        return;
    };
    for page in ["fast", "slow"] {
        if page == "slow" {
            let tab = rig.states["v"].tab.clone();
            let url = format!("{}/slow", s.url);
            rig.ask("v", "navigate", json!({ "tab": tab, "url": url }));
            rig.title("moving").await;
        }
        for _ in 0..3 {
            rig.picture("a moving page", |p| p.data.len() > 30_000).await;
        }
        rig.click(400, 300);
        rig.title("pressed").await;
        // This test and its browsers run on this one thread: Chromium draws on, and nothing is taken from it.
        std::thread::sleep(Duration::from_secs(3));
        rig.picture("the page as it is at last", |p| p.data.len() < 30_000)
            .await;
        // It came once.
        assert_eq!(rig.settle().await, []);
    }
}

// 4
#[tokio::test]
async fn the_picture_has_the_size_and_the_fineness_asked_for() {
    let s = site(&[("/", FORM)]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    for (width, height, scale, size) in [
        (800, 600, 1.0, (800, 600)),
        (500, 700, 2.0, (1000, 1400)),
        (500, 700, 1.0, (500, 700)),
        (390, 844, 2.0, (780, 1688)),
        // No finer than twice.
        (400, 300, 3.0, (800, 600)),
    ] {
        rig.ask(
            "v",
            "resize",
            json!({ "width": width, "height": height, "scale": scale }),
        );
        let near = |a: i64, b: i64| (a - b).abs() <= 1;
        rig.picture(&format!("{width} by {height} at {scale}"), |p| {
            near(p.size.0, size.0) && near(p.size.1, size.1) && p.css == (f64::from(width), f64::from(height))
        })
        .await;
    }
    // Two views of one tab: the one that looked last has its size, and both get that picture.
    let tab = rig.states["v"].tab.clone();
    rig.browsers.open("w".into(), "s", (640, 480, 1.0), None);
    let mut seen = Vec::new();
    rig.until("the new size in both views", |m| {
        for view in ["v", "w"] {
            if picture_of(view, m).is_some_and(|p| p.css == (640.0, 480.0)) && !seen.contains(&view) {
                seen.push(view);
            }
        }
        (seen.len() == 2).then_some(())
    })
    .await;
    assert_eq!(rig.states["w"].tab, tab);
}

// 5
#[tokio::test]
async fn the_element_at_a_place_is_told_by_its_name_and_its_rectangle() {
    let s = site(&[
        ("/", FORM),
        (
            "/deep",
            r#"<!doctype html><title>deep</title><style>* { margin: 0; border: 0 }</style>
            <iframe src="/" style="position: absolute; left: 100px; top: 50px; width: 400px; height: 300px"></iframe>"#,
        ),
    ]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let e = rig.element(50, 20).await;
    assert_eq!((e.label.as_str(), e.name.as_deref()), ("button.at", Some("Go on")));
    assert_eq!((e.role.as_deref(), e.selector.len()), (Some("button"), 1));
    assert_eq!(
        (e.rect.x, e.rect.y, e.rect.width, e.rect.height),
        (10.0, 10.0, 200.0, 40.0)
    );
    assert_eq!(e.url, format!("{}/", s.url));
    assert_eq!(rig.element(50, 120).await.name.as_deref(), Some("Name"));
    // Nothing of what is in a password's field.
    let secret = format!("{:?}", rig.element(50, 220).await);
    assert!(!secret.contains("hunter2"), "{secret}");
    // It was only looked at.
    assert_eq!(rig.states["v"].shown().title, "form");

    let tab = rig.states["v"].tab.clone();
    rig.ask("v", "navigate", json!({ "tab": tab, "url": format!("{}/deep", s.url) }));
    rig.title("deep").await;
    rig.loaded("v").await;
    let e = rig.element(150, 80).await;
    assert_eq!((e.name.as_deref(), e.selector.len()), (Some("Go on"), 2));
    assert_eq!((e.rect.x, e.rect.y), (110.0, 60.0));
}

// 6
#[tokio::test]
async fn addresses_that_are_not_of_the_web_do_not_open_however_they_are_asked_for() {
    let s = site(&[
        (
            "/",
            r#"<!doctype html><title>links</title><style>* { margin: 0 } a { position: absolute; display: block; left: 0; width: 200px; height: 40px }</style>
            <a style="top: 0" href="file:///etc/hosts">file</a>
            <a style="top: 50px" href="chrome://version/">chrome</a>
            <a style="top: 100px" href="file:///etc/hosts" target="_blank">window</a>
            <a style="top: 150px" href="/to-file">redirect</a>
            <a style="top: 200px" href="/blob">blob</a>
            <a style="top: 250px" href="javascript:void(document.title = 'here')">script</a>"#,
        ),
        ("/to-file", "-> file:///etc/hosts"),
        ("/to-chrome", "-> chrome://version/"),
        (
            "/blob",
            r#"<!doctype html><title>blob</title><script>location.href = URL.createObjectURL(new Blob(["<title>in a blob</title>"], { type: "text/html" }))</script>"#,
        ),
        (
            "/frames",
            r#"<!doctype html><title>frames</title><iframe src="file:///etc/hosts"></iframe><iframe src="/to-file"></iframe>"#,
        ),
    ]);
    let home = format!("{}/", s.url);
    let Some(mut rig) = Rig::page(home.clone()).await else {
        return;
    };
    let tab = rig.states["v"].tab.clone().unwrap();
    // Directly.
    for url in [
        "file:///etc/hosts",
        "chrome://version/",
        "about:blank",
        "data:text/html,x",
    ] {
        rig.ask("v", "navigate", json!({ "tab": tab, "url": url }));
        let refused = |m: &DaemonToHub| match m {
            DaemonToHub::BrowserRefused { error, message, .. } => Some((message.clone(), error.clone())),
            _ => None,
        };
        let (message, error) = rig.until(url, refused).await;
        assert_eq!(
            (message.as_str(), error.as_str()),
            ("browser.navigate", address::ONLY_WEB)
        );
    }
    // By links that Chromium refuses: the page stays, and still works.
    for y in [20, 70, 120] {
        rig.click(50, y);
    }
    rig.click(50, 270);
    rig.title("here").await;
    rig.settle().await;
    let at = rig.states["v"].tabs.iter().find(|t| t.id == tab).unwrap().url.clone();
    assert_eq!(at, home);
    rig.ask("v", "tab.select", json!({ "tab": tab }));
    // By redirects.
    for path in ["/to-file", "/to-chrome"] {
        let url = format!("{}{path}", s.url);
        rig.ask("v", "navigate", json!({ "tab": tab, "url": url }));
        let blocked =
            |s: &State| s.shown().url == url && s.shown().error.as_ref().is_some_and(|e| e.kind == Kind::Blocked);
        rig.state("v", path, blocked).await;
    }
    // By a page that goes there itself.
    rig.ask("v", "navigate", json!({ "tab": tab, "url": format!("{}/blob", s.url) }));
    let left =
        |s: &State| s.shown().url.is_empty() && s.shown().error.as_ref().is_some_and(|e| e.kind == Kind::Blocked);
    rig.state("v", "the page of a blob is left", left).await;
    // In frames: the page is shown without them.
    rig.ask(
        "v",
        "navigate",
        json!({ "tab": tab, "url": format!("{}/frames", s.url) }),
    );
    rig.title("frames").await;
    rig.settle().await;
    let bad: Vec<_> = rig
        .addresses
        .iter()
        .filter(|a| !a.is_empty() && !a.starts_with(&s.url))
        .collect();
    assert_eq!(bad, [""; 0]);
}

/// Whether it is the one that is downloaded: it has no code that opens another program.
fn is_shell(program: &Path) -> bool {
    program.ends_with("chrome-headless-shell")
}

/// An xdg-open in `shim` that writes down what it is to open.
fn noting_xdg_open(shim: &Path) -> PathBuf {
    let (file, log) = (shim.join("xdg-open"), shim.join("opened"));
    std::fs::create_dir_all(shim).unwrap();
    write_program(&file, &format!("#!/bin/sh\necho \"$1\" >>'{}'\n", log.display()));
    log
}

// 6: a script that goes to mailto: is no link, and Chromium asks nobody before it opens the mail program.
#[tokio::test]
async fn a_page_that_goes_to_a_mail_address_opens_no_program() {
    let s = site(&[(
        "/",
        "<!doctype html><title>home</title><body style='height: 600px' onclick=\"location.href = 'mailto:a@example.com'; setTimeout(() => document.title = 'stayed', 1500)\">",
    )]);
    let home = format!("{}/", s.url);
    let Some(mut rig) = Rig::new().await else { return };
    let opened = noting_xdg_open(&rig.dir.path().join("browser/shim"));
    rig.open("v", "s", Some(home.clone())).await;
    rig.loaded("v").await;
    rig.click(50, 50);
    let shell = is_shell(&program().unwrap());
    if cfg!(target_os = "macos") && !shell {
        // Chromium itself refuses, before it looks for a program. What it shows instead can be left.
        let refused = |s: &State| {
            let t = s.shown();
            t.url == "mailto:a@example.com"
                && t.can_back == Some(true)
                && t.error
                    .as_ref()
                    .is_some_and(|e| (e.kind, e.text.as_str()) == (Kind::Blocked, address::ONLY_WEB))
        };
        rig.state("v", "it is refused", refused).await;
        let tab = rig.states["v"].tab.clone();
        rig.ask("v", "history", json!({ "tab": tab, "action": "back" }));
        rig.state("v", "the page again", |s| {
            s.shown().url == home && s.shown().title == "home" && s.shown().error.is_none()
        })
        .await;
    } else {
        // It stays, and what is run is the xdg-open of the shim, not the machine's.
        rig.title("stayed").await;
        assert_eq!(rig.states["v"].shown().url, home);
        assert_eq!(opened.exists(), !shell);
    }
}

// 6: the setting that stops it where no xdg-open stands between, seen where one tells what is opened.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_setting_keeps_chromium_from_opening_a_mail_program() {
    let Some(program) = program().filter(|p| !is_shell(p)) else {
        return;
    };
    // By itself, with no click.
    let s = site(&[(
        "/",
        "<!doctype html><script>location.href = 'mailto:a@example.com'</script>",
    )]);
    let env = ["PATH", "HOME"]
        .map(|k| (k.to_string(), std::env::var(k).unwrap()))
        .into_iter()
        .collect();
    for barred in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (data, shim) = (dir.path().join("data"), dir.path().join("shim"));
        let opened = noting_xdg_open(&shim);
        if barred {
            process::bar_mail(&data).unwrap();
        }
        let (chromium, _events) = process::start(&program, &data, &shim, &env).await.unwrap();
        let page = json!({ "url": format!("{}/", s.url) });
        chromium.cdp.call(None, "Target.createTarget", page).await.unwrap();
        let end = Instant::now() + WAIT;
        loop {
            assert!(Instant::now() < end, "neither opened nor refused; barred: {barred}");
            let targets = chromium.cdp.call(None, "Target.getTargets", json!({})).await.unwrap();
            let refused = targets["targetInfos"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["url"] == "mailto:a@example.com");
            if (barred && refused) || opened.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(opened.exists(), !barred);
        chromium.end().await;
    }
}

// 7, 13
#[tokio::test]
async fn a_chromium_that_is_missing_or_does_not_start_is_told_with_the_reason() {
    let mut rig = Rig::over(None, None);
    rig.open("v", "s", Some("http://localhost:9/".into())).await;
    let s = rig.state("v", "missing", |s| s.status == Status::Missing).await;
    assert!(s.error.is_some());
    assert_eq!(s.shown().url, "http://localhost:9/");
    assert_eq!(rig.browsers.info("s"), None);
    // The ports are told all the same.
    rig.ask("v", "ports.get", json!({ "requestId": "p" }));
    let ports: Vec<BrowserPort> = rig
        .until("browser.ports", |m| match m {
            DaemonToHub::BrowserPorts { error: None, ports, .. } => Some(ports.clone()),
            _ => None,
        })
        .await;
    assert!(ports.len() <= 100);

    let broken = rig.dir.path().join("broken");
    write_program(&broken, "#!/bin/sh\necho 'it is broken' >&2\nexit 1\n");
    *rig.find.lock().unwrap() = Some(broken);
    rig.ask("v", "close", json!({}));
    rig.open("v", "s", None).await;
    let s = rig.state("v", "failed", |s| s.status == Status::Failed).await;
    assert!(s.error.unwrap().contains("it is broken"));
}

/// Speaks as a busy Chromium does, for one tab: its first document takes a while to answer and the page's process ends
/// if it is told to go before that, and the history is refused twice after a page has come.
const BUSY: &str = r#"#!/usr/bin/perl
use strict;
open(my $in, "<&=3") or die;
open(my $out, ">&=4") or die;
my ($buf, $answered, $asked) = ("", 0, 0);
sub tell_of { my $m = shift; $m .= "\0"; syswrite($out, $m); }
sub event { tell_of(qq({"method":"$_[0]","sessionId":"S","params":$_[1]})); }
while (1) {
  while ($buf !~ /\0/) { sysread($in, $buf, 65536, length $buf) or exit; }
  $buf =~ s/^([^\0]*)\0//;
  my $m = $1;
  my ($id) = $m =~ /"id":(\d+)/;
  my ($method) = $m =~ /"method":"([^"]+)"/;
  my $answer = "{}";
  if ($method eq "Target.getTargets") {
    $answer = '{"targetInfos":[]}';
  } elsif ($method eq "Target.createTarget") {
    tell_of('{"method":"Target.attachedToTarget","params":{"sessionId":"S","targetInfo":{"targetId":"T","type":"page"}}}');
    $answer = '{"targetId":"T"}';
  } elsif ($method eq "Runtime.evaluate" && !$answered) {
    select(undef, undef, undef, 0.5);
    my $bits = "";
    vec($bits, fileno($in), 1) = 1;
    sysread($in, $buf, 65536, length $buf) if select($bits, undef, undef, 0);
    exit 1 if $buf =~ /"Page.navigate"/;
    $answered = 1;
  } elsif ($method eq "Page.navigate") {
    exit 1 unless $answered;
    my ($url) = $m =~ /"url":"([^"]+)"/;
    event("Page.frameNavigated", qq({"frame":{"id":"T","loaderId":"L","url":"$url"}}));
    event("Runtime.executionContextCreated", '{"context":{"id":7,"name":"gasho","auxData":{"frameId":"T"}}}');
    event("Runtime.bindingCalled", '{"name":"gashoTell","executionContextId":7,"payload":"{\\"title\\":\\"' . substr($url, -1) . '\\"}"}');
    $asked = 0;
  } elsif ($method eq "Page.getNavigationHistory") {
    if ($asked++ < 2) {
      tell_of(qq({"id":$id,"error":{"code":-32000,"message":"Not attached to an active page"}}));
      next;
    }
    $answer = '{"currentIndex":1,"entries":[{"id":1,"url":"http://localhost/"},{"id":2,"url":"http://localhost/b"}]}';
  }
  tell_of(qq({"id":$id,"result":$answer}));
  exit if $method eq "Browser.close";
}
"#;

// 7
#[tokio::test]
async fn a_busy_chromium_is_told_to_go_once_it_answers_and_asked_again_for_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let busy = dir.path().join("busy");
    write_program(&busy, BUSY);
    let mut rig = Rig::over(Some(busy), None);
    rig.open("v", "s", Some("http://localhost/a".into())).await;
    // Told to go elsewhere before it could go at all.
    let tab = rig.state("v", "the tab", |s| s.tab.is_some()).await.tab;
    rig.ask("v", "navigate", json!({ "tab": tab, "url": "http://localhost/b" }));
    let s = rig
        .state("v", "the page and its history", |s| {
            s.shown().title == "b" && s.shown().can_back.is_some()
        })
        .await;
    assert_eq!(s.status, Status::Ready);
    assert_eq!(s.shown().url, "http://localhost/b");
}

// 7
#[tokio::test]
async fn a_chromium_that_ends_is_told_and_opened_again_where_it_was() {
    let s = site(&[("/", FORM)]);
    let url = format!("{}/", s.url);
    let Some(mut rig) = Rig::page(url.clone()).await else {
        return;
    };
    assert_eq!(rig.browsers.info("s").map(|b| b.tabs), Some(Int(1)));
    let group = rig.group("s");
    // SAFETY: the group is this test's Chromium.
    unsafe { libc::kill(-group, libc::SIGKILL) };
    let ended = rig.state("v", "failed", |s| s.status == Status::Failed).await;
    assert!(ended.error.is_some());
    assert_eq!(ended.shown().url, url);
    rig.ask("v", "close", json!({}));
    rig.states.clear();
    rig.open("v", "s", None).await;
    rig.loaded("v").await;
    assert_eq!(
        (rig.states["v"].tabs.len(), rig.states["v"].shown().url.as_str()),
        (1, url.as_str())
    );
    rig.ask("v", "show", json!({ "shown": true }));
    rig.picture("the page again", |_| true).await;
    assert_ne!(rig.group("s"), group);
}

// 8 (with chromium/tests.rs)
#[tokio::test]
async fn a_chromium_is_downloaded_when_asked_and_not_used_unless_its_hash_matches() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_chromium_is_downloaded_when_asked_and_not_used_unless_its_hash_matches",
    ) {
        return;
    }
    let program = b"#!/bin/sh\necho 'it ran' >&2\nexit 1\n";
    let zip = chromium::tests::zip_of(&[("shell/chrome-headless-shell", 0o100_755, program)]);
    let (_server, good) = chromium::tests::served(&zip);
    let mut other = good.clone();
    other.asset.sha256 = "0".repeat(64);
    for (download, status) in [(other, Status::Missing), (good, Status::Failed)] {
        let mut rig = Rig::over(None, Some(download));
        rig.open("v", "s", None).await;
        // Nothing is downloaded unasked.
        let s = rig.state("v", "missing", |s| s.status == Status::Missing).await;
        assert_eq!(s.error, None);
        assert!(!rig.dir.path().join("browser/chromium").exists());
        rig.ask("v", "install", json!({}));
        rig.state("v", "installing", |s| s.status == Status::Installing).await;
        let s = rig.state("v", "installed or not", |s| s.status == status).await;
        let e = s.error.unwrap();
        assert!(
            e.contains(if status == Status::Failed { "it ran" } else { "SHA-256" }),
            "{e}"
        );
    }
}

// 18
#[tokio::test]
async fn nothing_is_downloaded_where_it_could_not_have_its_sandbox() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "nothing_is_downloaded_where_it_could_not_have_its_sandbox",
    ) {
        return;
    }
    let zip = chromium::tests::zip_of(&[(
        "shell/chrome-headless-shell",
        0o100_755,
        b"#!/bin/sh\necho 'it ran' >&2\nexit 1\n",
    )]);
    let (server, download) = chromium::tests::served(&zip);
    let mut rig = Rig::on(None, Some(download.clone()), || true);
    rig.open("v", "s", None).await;
    let s = rig.state("v", "failed", |s| s.status == Status::Failed).await;
    assert!(s.error.unwrap().contains("パッケージで入れて"));
    rig.ask("v", "install", json!({}));
    rig.settle().await;
    assert_eq!((rig.states["v"].status, server.asked().len()), (Status::Failed, 0));
    // One that is there already is tried all the same.
    chromium::fetch(&rig.dir.path().join("browser/chromium"), &download, &mut |_| {}).unwrap();
    rig.ask("v", "close", json!({}));
    rig.states.clear();
    rig.open("v", "s", None).await;
    let s = rig.state("v", "failed", |s| s.status == Status::Failed).await;
    assert!(s.error.unwrap().contains("it ran"));
}

// 9
#[tokio::test]
async fn a_session_that_is_over_takes_its_chromium_and_its_data_with_it() {
    let s = site(&[("/", FORM)]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let (group, folder) = (rig.group("s"), rig.folder("s"));
    assert!(runs(group) && folder.join("data").is_dir());
    rig.browsers.rekey("s", "t");
    assert_eq!(rig.browsers.sessions(), ["t"]);
    rig.browsers.remove("t").await;
    assert!(!runs(group) && !folder.exists());
    rig.until("browser.closed", |m| {
        matches!(m, DaemonToHub::BrowserClosed { .. }).then_some(())
    })
    .await;

    // gasho-daemon ends: the Chromium does, and the data stays for the next, which knows whose it is.
    rig.open("w", "u", Some(format!("{}/", s.url))).await;
    rig.state("w", "ready", |s| s.status == Status::Ready).await;
    let (group, folder) = (rig.group("u"), rig.folder("u"));
    rig.browsers.stop_all().await;
    assert!(!runs(group) && folder.join("data").is_dir());
    let source = Source {
        find: Box::new(|_| None),
        download: None,
        barred: || false,
    };
    let dir = rig.dir.path().join("browser");
    std::fs::create_dir(dir.join("profiles/cut-off")).unwrap();
    let nothing: SendFn = Arc::new(|_| {});
    let next = Browsers::with(
        dir.clone(),
        IndexMap::new(),
        source,
        nothing,
        Arc::new(|| 0),
        Arc::new(|| {}),
    );
    assert_eq!(next.sessions(), ["u"]);
    assert!(!dir.join("profiles/cut-off").exists());
    next.remove("u").await;
    assert!(!folder.exists());
}

// 9: cut short, the folder would be nobody's, and the logins in it lost
#[test]
fn whose_a_folder_is_stays_told_when_the_new_id_cannot_be_written() {
    const DIR: &str = "GASHO_TEST_BROWSER_REKEY_DIR";
    let browsers = |dir: &Path| {
        let source = Source {
            find: Box::new(|_| None),
            download: None,
            barred: || false,
        };
        let nothing: SendFn = Arc::new(|_| {});
        Browsers::with(
            dir.to_path_buf(),
            IndexMap::new(),
            source,
            nothing,
            Arc::new(|| 0),
            Arc::new(|| {}),
        )
    };
    if let Some(dir) = std::env::var_os(DIR) {
        browsers(Path::new(&dir)).rekey("before", "after");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let folder = new_folder(dir.path(), "before").unwrap();
    for cut_short in [false, true] {
        let out = crate::util::test_again_with_little_room(
            module_path!(),
            "whose_a_folder_is_stays_told_when_the_new_id_cannot_be_written",
            0,
            cut_short,
            (DIR, dir.path()),
        );
        assert_eq!(out.status.success(), !cut_short, "{out:?}");
        assert_eq!(browsers(dir.path()).sessions(), ["before"], "cut short: {cut_short}");
        if !cut_short {
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        }
    }
    browsers(dir.path()).rekey("before", "after");
    assert_eq!(browsers(dir.path()).sessions(), ["after"]);
}

// 10
#[tokio::test]
async fn a_page_that_asks_in_a_window_of_its_own_goes_on() {
    let s = site(&[
        (
            "/",
            r#"<!doctype html><title>asks</title><style>* { margin: 0 } .at { position: absolute; left: 0; width: 200px; height: 40px }</style>
        <button class="at" style="top: 0" onclick="alert('first'); document.title = [confirm('sure?'), prompt('name?')].join()">ask</button>
        <input class="at" style="top: 50px" type="file">
        <button class="at" style="top: 100px" onclick="document.title = 'after'">after</button>
        <script>addEventListener("beforeunload", (e) => e.preventDefault())</script>"#,
        ),
        ("/next", FORM),
    ]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    rig.click(50, 20);
    rig.title("false,").await;
    let said = rig.console().await;
    for text in ["first", "sure?", "name?"] {
        assert!(said.contains(&(Level::Info, text.to_string())), "{said:?}");
    }
    // Choosing a file, and leaving.
    rig.click(50, 70);
    rig.click(50, 120);
    rig.title("after").await;
    let tab = rig.states["v"].tab.clone();
    rig.ask("v", "navigate", json!({ "tab": tab, "url": format!("{}/next", s.url) }));
    rig.title("form").await;
}

// 11
#[tokio::test]
async fn a_chromium_listens_on_no_port() {
    let s = site(&[("/", FORM)]);
    let Some(rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let group = rig.group("s");
    // SAFETY: only asks.
    let its = |pid: i32| unsafe { libc::getpgid(pid) } == group;
    let found = ports::found().await.unwrap();
    // This test's own server is seen: the list is of this machine.
    let port: u16 = s.url.rsplit(':').next().unwrap().parse().unwrap();
    assert!(found.iter().any(|(p, _)| *p == port));
    let open: Vec<_> = found
        .iter()
        .filter(|(_, p)| p.as_ref().is_some_and(|(pid, _)| its(*pid)))
        .collect();
    assert!(open.is_empty(), "{open:?}");
}

// 14
#[tokio::test]
async fn clearing_the_data_forgets_the_login_of_this_session_alone() {
    let s = site(&[
        (
            "/login",
            "<!doctype html><title>login</title><script>document.cookie = 'who=me; max-age=9999'; localStorage.who = 'me'</script>",
        ),
        (
            "/",
            "<!doctype html><title>-</title><script>document.title = (document.cookie || 'nobody') + ' ' + (localStorage.who || 'nobody') + ' ' + performance.timeOrigin</script>",
        ),
    ]);
    let Some(mut rig) = Rig::new().await else { return };
    let home = format!("{}/", s.url);
    for (view, session) in [("v", "s"), ("w", "t")] {
        rig.open(view, session, Some(format!("{}/login", s.url))).await;
        rig.state(view, "login", |s| {
            s.shown().title == "login" && s.shown().loading.is_none()
        })
        .await;
        let tab = rig.states[view].tab.clone();
        rig.ask(view, "navigate", json!({ "tab": tab, "url": home }));
        rig.state(view, "logged in", |s| s.shown().title.starts_with("who=me me "))
            .await;
    }
    rig.ask("v", "data.clear", json!({ "requestId": "d" }));
    let error = rig
        .until("browser.data.cleared", |m| match m {
            DaemonToHub::BrowserDataCleared { error, view, .. } if view == "v" => Some(error.clone()),
            _ => None,
        })
        .await;
    assert_eq!(error, None);
    // The page is read again by itself.
    let s = rig
        .state("v", "logged out", |s| s.shown().title.starts_with("nobody nobody "))
        .await;
    assert_eq!((s.tabs.len(), s.shown().url.as_str()), (1, home.as_str()));
    // The other's, read again, has the title of another load. (That it loads may be over before a state tells it.)
    let before = rig.states["w"].shown().title.clone();
    let tab = rig.states["w"].tab.clone();
    rig.ask("w", "history", json!({ "tab": tab, "action": "reload" }));
    let again = |s: &State| s.shown().title.contains(' ') && s.shown().title != before;
    let s = rig.state("w", "the other session is read again", again).await;
    assert!(s.shown().title.starts_with("who=me me "), "{}", s.shown().title);
}

// 14 and 16
#[tokio::test]
async fn the_pictures_go_on_when_the_data_is_cleared_while_marks_are_measured() {
    let s = site(&[("/", FORM)]);
    let url = format!("{}/", s.url);
    let Some(mut rig) = Rig::page(url.clone()).await else {
        return;
    };
    rig.settled("the page", |_| true).await;
    // The marks of the picture at hand begin to be measured, and Chromium is let go before it has answered.
    let tab = rig.states["v"].tab.clone();
    let marks = json!([{ "id": "a", "selector": [".go"], "url": url }]);
    rig.ask("v", "marks.set", json!({ "tab": tab, "marks": marks }));
    rig.ask("v", "data.clear", json!({ "requestId": "d" }));
    rig.until("browser.data.cleared", |m| {
        matches!(m, DaemonToHub::BrowserDataCleared { error: None, .. }).then_some(())
    })
    .await;
    let marks = rig.picture("the page read again", |_| true).await.marks.unwrap();
    assert_eq!(marks[0].id, "a");
}

#[tokio::test]
async fn what_a_page_makes_very_long_is_told_in_messages_the_gasho_server_passes_on() {
    // A page of a short address that gives itself a long one, and writes more than 1 MB.
    let s = site(&[(
        "/",
        r#"<!doctype html><title>-</title><style>* { margin: 0 }</style><button style="width: 200px; height: 40px">Go</button>
        <script>for (let i = 0; i < 200; i++) console.log(i + " " + "世".repeat(3000));
        history.replaceState(null, "", "/?" + "a".repeat(1200000)); document.title = "long"</script>"#,
    )]);
    let Some(mut rig) = Rig::new().await else { return };
    rig.open("v", "s", Some(format!("{}/", s.url))).await;
    let passes = |m: &DaemonToHub| {
        let long = serde_json::to_string(m).unwrap().len();
        assert!(long <= 1 << 20, "{long} bytes");
    };
    rig.until("the long address", |m| match m {
        DaemonToHub::BrowserState { tabs, .. } => {
            passes(m);
            tabs.iter()
                .any(|t| t.title == "long" && t.url.ends_with('…'))
                .then_some(())
        }
        _ => None,
    })
    .await;
    let tab = rig.states["v"].tab.clone();
    rig.ask("v", "console.get", json!({ "requestId": "c", "tab": tab }));
    let (first, last) = rig
        .until("browser.console", |m| match m {
            DaemonToHub::BrowserConsole { entries, .. } => {
                passes(m);
                let last = entries.iter().any(|e| e.text.starts_with("199 "));
                Some((entries[0].text.clone(), last))
            }
            _ => None,
        })
        .await;
    assert!(first.starts_with("これより古い "), "{first}");
    assert!(last, "the newest is not there");
    // An element has the address its tab is told to have.
    let e = rig.element(50, 20).await;
    assert_eq!((e.name.as_deref(), &e.url), (Some("Go"), &rig.states["v"].shown().url));
}

// 15
#[tokio::test]
async fn the_text_selected_is_told_but_not_a_passwords() {
    let long = format!(
        "<!doctype html><title>long</title><textarea id=t>{}</textarea><script>t.focus(); t.select()</script>",
        "x".repeat(100_001)
    );
    let s = site(&[("/", FORM), ("/long", &long)]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    assert_eq!(rig.selection().await, (String::new(), false));
    // Three clicks select a paragraph.
    for clicks in 1..=3 {
        for action in ["down", "up"] {
            let i = json!({ "type": "mouse", "action": action, "x": 30, "y": 310, "button": "left", "clicks": clicks });
            rig.input("v", i);
        }
    }
    let mut got = String::new();
    for _ in 0..50 {
        got = rig.selection().await.0;
        if got.contains('世') {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(got.trim(), "hello 世界");
    // In a field, and in a password's.
    for (y, text) in [(120, "abc"), (220, "")] {
        rig.click(50, y);
        if !text.is_empty() {
            rig.input("v", json!({ "type": "text", "text": text }));
            rig.title("typed abc").await;
        }
        // The caret has arrived when the field is told.
        rig.key("a", "KeyA", None, &["meta"]);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(rig.selection().await, (text.to_string(), false));
    }
    let tab = rig.states["v"].tab.clone();
    rig.ask("v", "navigate", json!({ "tab": tab, "url": format!("{}/long", s.url) }));
    rig.title("long").await;
    rig.loaded("v").await;
    let (text, truncated) = rig.selection().await;
    assert_eq!((text.len(), truncated), (100_000, true));
}

// 16
#[tokio::test]
async fn the_marks_stay_on_their_elements_as_the_page_scrolls() {
    let s = site(&[(
        "/",
        r#"<!doctype html><title>tall</title><style>* { margin: 0 }</style>
        <div style="height: 4000px"><p id="here" style="position: absolute; left: 20px; top: 300px; width: 100px; height: 40px">x</p></div>"#,
    )]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let tab = rig.states["v"].tab.clone();
    let url = format!("{}/#part", s.url);
    rig.ask(
        "v",
        "marks.set",
        json!({ "tab": tab, "marks": [
            { "id": "a", "selector": ["#here"], "url": url },
            { "id": "b", "selector": ["#gone"], "url": url },
            { "id": "c", "selector": ["#here"], "url": format!("{}/other", s.url) },
        ] }),
    );
    let first = rig.picture("the marks", |p| p.marks.is_some()).await.marks.unwrap();
    let ids: Vec<&str> = first.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
    let top = |m: &[BrowserMarkRect]| m[0].rect.as_ref().unwrap().y;
    assert_eq!((top(&first), first[0].rect.as_ref().unwrap().x), (300.0, 20.0));
    assert!(first[1].rect.is_none() && first[2].rect.is_none());

    rig.input("v", json!({ "type": "wheel", "x": 100, "y": 100, "dx": 0, "dy": 120 }));
    let at = |p: &Picture| p.marks.as_ref().and_then(|m| m[0].rect.as_ref()).map(|r| r.y);
    let last = rig.settled("the scroll", |p| at(p) == Some(180.0)).await;
    assert_eq!(at(&last), Some(180.0));
    // It is there that the element is.
    let e = rig.element(50, 190).await;
    assert_eq!((e.selector, e.rect.y), (vec!["#here".to_string()], 180.0));

    // Scrolled back into sight by its selector.
    rig.input("v", json!({ "type": "wheel", "x": 100, "y": 100, "dx": 0, "dy": 2000 }));
    let above = |p: &Picture| at(p).is_some_and(|y| y < 0.0);
    let last = rig.settled("the element out of sight", above).await;
    assert!(above(&last), "{:?}", at(&last));
    rig.ask("v", "element.reveal", json!({ "tab": tab, "selector": ["#here"] }));
    let seen = |p: &Picture| at(p).is_some_and(|y| (0.0..=560.0).contains(&y));
    let last = rig.settled("the element in sight", seen).await;
    assert!(seen(&last), "{:?}", at(&last));
}

// 17
#[tokio::test]
async fn a_select_tells_its_choices_and_takes_the_one_chosen() {
    let s = site(&[(
        "/",
        r#"<!doctype html><title>choose</title><style>* { margin: 0 } select { position: absolute; left: 10px; width: 200px; height: 30px }</style>
        <select id="s" style="top: 10px"><option>a</option><option hidden>never</option>
          <optgroup label="G"><option value="secret">b</option><option disabled>c</option></optgroup>
          <optgroup label="N" disabled><option>d</option></optgroup><option>e</option></select>
        <select style="top: 60px" onmousedown="event.preventDefault(); document.title = 'its own'"><option>x</option></select>
        <div style="height: 3000px"></div>
        <script>let n = 0; s.oninput = () => n++; s.onchange = () => { document.title = `${s.value} ${n}`; };</script>"#,
    )]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    // Another looks at the same tab: the list is not theirs.
    rig.open("w", "s", None).await;
    let (first, list) = rig.opened(50, 25).await;
    let told: Vec<_> = list
        .options
        .iter()
        .map(|o| (o.label.as_str(), o.group.as_deref(), o.disabled == Some(true)))
        .collect();
    assert_eq!(
        told,
        [
            ("a", None, false),
            ("b", Some("G"), false),
            ("c", Some("G"), true),
            ("d", Some("N"), true),
            ("e", None, false)
        ]
    );
    let of = |l: &BrowserSelectList| l.selected.iter().map(|n| n.0).collect::<Vec<_>>();
    assert_eq!((of(&list), list.multiple, list.truncated), (vec![0], None, None));
    let r = &list.rect;
    assert_eq!((r.x, r.y, r.width, r.height), (10.0, 10.0, 200.0, 30.0));
    rig.choose(&first, Some(&[1]));
    rig.title("secret 1").await;

    // Given up, chosen again as it is, and chosen after it is over: nothing changes.
    let (id, list) = rig.opened(50, 25).await;
    assert_eq!(of(&list), [1]);
    assert_ne!(id, first);
    rig.choose(&id, None);
    rig.choose(&id, Some(&[4]));
    let (id, _) = rig.opened(50, 25).await;
    rig.choose(&id, Some(&[1]));
    // What cannot be chosen is refused.
    for wrong in [&[2][..], &[3], &[9], &[-1], &[], &[0, 1]] {
        let (id, _) = rig.opened(50, 25).await;
        rig.choose(&id, Some(wrong));
        rig.until("the refusal", |m| match m {
            DaemonToHub::BrowserRefused { message, .. } => (message == "browser.select.choose").then_some(()),
            _ => None,
        })
        .await;
    }
    rig.settle().await;
    assert_eq!(rig.states["v"].shown().title, "secret 1");

    // Opened with the keys, on the one that has the focus.
    for (key, code, text, held) in [
        (" ", "Space", Some(" "), &[][..]),
        ("Enter", "Enter", None, &[]),
        ("ArrowDown", "ArrowDown", None, &["alt"]),
    ] {
        rig.key(key, code, text, held);
        let (_, id, list) = rig.list().await;
        assert_eq!(of(&list.expect("closed")), [1], "{key}");
        rig.choose(&id, None);
    }

    // The page moves it, somebody presses elsewhere, or the view goes: it closes.
    let (id, _) = rig.opened(50, 25).await;
    rig.input("v", json!({ "type": "wheel", "x": 100, "y": 300, "dx": 0, "dy": 5 }));
    assert_eq!(rig.list().await, ("v".into(), id, None));
    rig.input("v", json!({ "type": "wheel", "x": 100, "y": 300, "dx": 0, "dy": -50 }));
    rig.settle().await;
    let (id, _) = rig.opened(50, 25).await;
    rig.click(400, 300);
    assert_eq!(rig.list().await, ("v".into(), id, None));
    // The page does something of its own with the press.
    rig.click(50, 75);
    rig.title("its own").await;
    let (id, _) = rig.opened(50, 25).await;
    rig.ask("v", "show", json!({ "shown": false }));
    assert_eq!(rig.list().await, ("v".into(), id, None));
}

// 19
#[tokio::test]
async fn the_editing_keys_of_every_system_work_in_a_text_field_and_leave_the_page_alone() {
    const TEXT: &str = "one two\\nthree four five";
    let page = format!(
        r#"<!doctype html><title>edit</title><style>* {{ margin: 0 }} textarea {{ position: absolute; left: 0; top: 10px; width: 300px; height: 100px }}</style>
        <textarea id="t"></textarea><input style="position: absolute; left: 0; top: 200px; width: 300px; height: 30px" oninput="document.title = 'field ' + this.value">
        <div style="height: 4000px"></div><script>
        let from = 0;
        // Each key begins at the caret that the click before told of.
        addEventListener("mousedown", (e) => {{ from = e.clientX; }});
        addEventListener("keydown", () => {{ if (document.activeElement === t) {{ t.value = "{TEXT}"; t.setSelectionRange(from, from); }} }});
        let n = 0;
        const told = () => `${{++n}} ${{t.selectionStart}} ${{t.selectionEnd}} ${{JSON.stringify(t.value).replaceAll(" ", "_")}}`;
        addEventListener("keyup", () => {{ if (document.activeElement === t) document.title = told(); }});
        addEventListener("scroll", () => {{ document.title = scrollY ? "scrolled" : "top"; }});
        </script>"#
    );
    let s = site(&[("/", &page)]);
    let Some(mut rig) = Rig::new().await else { return };
    // Without the animation of a scroll (150 ms), in which Chromium itself loses keys on a busy machine: one that comes
    // as the animation before it ends (chromium's 0d2942acfb24 mends that), and one whose own is first drawn when it
    // would already be over.
    rig.run_with("--disable-smooth-scrolling");
    rig.open("v", "s", Some(format!("{}/", s.url))).await;
    rig.loaded("v").await;
    let whole = "one two\nthree four five";
    let mut n = 0;
    for (key, held, caret, to, text) in [
        ("ArrowLeft", &["meta"][..], 14, (8, 8), whole),
        ("ArrowRight", &["meta"], 14, (23, 23), whole),
        ("ArrowUp", &["meta"], 14, (0, 0), whole),
        ("ArrowDown", &["meta"], 14, (23, 23), whole),
        ("ArrowLeft", &["meta", "shift"], 14, (8, 14), whole),
        ("ArrowDown", &["meta", "shift"], 14, (14, 23), whole),
        ("Backspace", &["meta"], 14, (8, 8), "one two\nfour five"),
        ("Delete", &["meta"], 14, (14, 14), "one two\nthree "),
        ("ArrowLeft", &["alt"], 18, (14, 14), whole),
        ("ArrowRight", &["alt", "shift"], 14, (14, 18), whole),
        ("Backspace", &["alt"], 18, (14, 14), "one two\nthree  five"),
        ("ArrowLeft", &["ctrl"], 18, (14, 14), whole),
        ("ArrowLeft", &["ctrl", "shift"], 18, (14, 18), whole),
        ("Backspace", &["ctrl"], 18, (14, 14), "one two\nthree  five"),
        ("Home", &["ctrl"], 14, (0, 0), whole),
        ("End", &["ctrl"], 3, (23, 23), whole),
    ] {
        rig.click(caret, 50);
        rig.key(key, key, None, held);
        n += 1;
        let text = serde_json::to_string(text).unwrap().replace(' ', "_");
        let title = format!("{n} {} {} {text}", to.0, to.1);
        rig.title(&title).await;
    }
    // Where a word ends differs between the systems: a space goes with it on some.
    for held in [&["alt"][..], &["ctrl"]] {
        rig.click(14, 50);
        rig.key("Delete", "Delete", None, held);
        n += 1;
        let start = format!("{n} 14 14 ");
        let s = rig
            .state("v", "a word deleted", |s| s.shown().title.starts_with(&start))
            .await;
        let title = &s.shown().title;
        assert!(!title.contains("four") && title.contains("five"), "{title}");
    }

    rig.click(50, 215);
    for (letter, code, held) in [("a", "KeyA", "meta"), ("b", "KeyB", "ctrl")] {
        rig.key(letter, code, Some(letter), &[]);
        rig.title(&format!("field {letter}")).await;
        rig.key("z", "KeyZ", None, &[held]);
        rig.title("field").await;
    }

    // Out of the field they are no commands, and the page scrolls with its keys.
    rig.click(400, 300);
    for (key, held) in [("ArrowLeft", &["alt"][..]), ("ArrowDown", &["meta", "shift"])] {
        rig.key(key, key, None, held);
    }
    // Nor do they reach Chromium's own shortcuts, which would open and close tabs.
    let before = rig.states["v"].tabs.len();
    for (key, code) in [("t", "KeyT"), ("w", "KeyW"), ("r", "KeyR")] {
        rig.key(key, code, None, &["ctrl"]);
        rig.key(key, code, None, &["meta"]);
    }
    rig.key("F1", "F1", None, &[]);
    rig.key("End", "End", None, &[]);
    rig.title("scrolled").await;
    assert_eq!(rig.states["v"].tabs.len(), before);
    rig.key("Home", "Home", None, &[]);
    rig.title("top").await;
}

#[tokio::test]
async fn fields_that_choose_in_a_window_of_their_own_take_keys_and_hold_nothing_up() {
    let fields = ["date", "time", "datetime-local", "month", "color", "text"]
        .map(|t| format!(r#"<input type="{t}" list="l" oninput="document.title = '{t} ' + this.value">"#));
    let page = format!(
        r#"<!doctype html><html lang="en"><title>fields</title><style>* {{ margin: 0 }} input, button {{ display: block; box-sizing: border-box; width: 240px; height: 40px }}</style>
        {}<button onclick="document.title = 'pressed ' + (window.n = (window.n || 0) + 1)">b</button><datalist id="l"><option value="apple"></datalist>"#,
        fields.join("")
    );
    // Without the list, which changes what the window of the first five holds.
    let s = site(&[("/", &page.replacen(r#" list="l""#, "", 5))]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let kinds = [
        ("date", "11112011", "date 2011-11-11"),
        ("time", "1111a", "time 11:11"),
        ("text", "ap", "text ap"),
    ];
    for (i, kind) in ["date", "time", "datetime-local", "month", "color", "text"]
        .into_iter()
        .enumerate()
    {
        let y = 40 * i as i32 + 20;
        if let Some((_, typed, title)) = kinds.iter().find(|(k, ..)| *k == kind) {
            rig.click(12, y);
            for c in typed.chars() {
                let code = if c.is_ascii_digit() {
                    format!("Digit{c}")
                } else {
                    format!("Key{}", c.to_ascii_uppercase())
                };
                let c = c.to_string();
                rig.key(&c, &code, Some(&c), &[]);
            }
            rig.title(title).await;
        }
        // Its window opened, the next press reaches the page.
        rig.click(230, y);
        rig.click(50, 260);
        rig.title(&format!("pressed {}", i + 1)).await;
    }
}

#[tokio::test]
async fn tabs_are_opened_by_links_closed_and_gone_through() {
    let s = site(&[
        (
            "/",
            r#"<!doctype html><title>one</title><style>* { margin: 0 } a { position: absolute; display: block; left: 0; width: 200px; height: 40px }</style>
            <a style="top: 0" href="/two" target="_blank">window</a><a style="top: 50px" href="/two">link</a>"#,
        ),
        (
            "/two",
            "<!doctype html><title>two</title><script>console.error('bad', 1)</script>",
        ),
    ]);
    let Some(mut rig) = Rig::page(format!("{}/", s.url)).await else {
        return;
    };
    let one = rig.states["v"].tab.clone().unwrap();
    // The view follows the window it opened.
    rig.click(50, 20);
    let two = |s: &State| s.tabs.len() == 2 && s.shown().title == "two" && s.shown().errors == Int(1);
    let state = rig.state("v", "the window", two).await;
    assert_ne!(state.tab.as_ref(), Some(&one));
    assert_eq!(rig.console().await, [(Level::Error, "bad 1".to_string())]);
    // A page that is still sends one, and it may have come before that state did.
    if rig.last.as_ref().is_none_or(|p| Some(&p.tab) != state.tab.as_ref()) {
        rig.picture("the window's picture", |p| Some(&p.tab) == state.tab.as_ref())
            .await;
    }
    rig.ask("v", "tab.close", json!({ "tab": state.tab }));
    rig.state("v", "the first again", |s| {
        s.tabs.len() == 1 && s.tab.as_ref() == Some(&one)
    })
    .await;
    // There and back.
    rig.click(50, 70);
    let state = rig
        .state("v", "the link", |s| {
            s.shown().title == "two" && s.shown().can_back.is_some()
        })
        .await;
    assert_eq!((state.tab.as_ref(), state.shown().can_forward), (Some(&one), None));
    rig.ask("v", "history", json!({ "tab": one, "action": "back" }));
    rig.state("v", "back", |s| {
        s.shown().title == "one" && s.shown().can_forward.is_some() && s.shown().can_back.is_none()
    })
    .await;
    // A server that is not there.
    rig.ask("v", "tab.add", json!({ "url": "http://localhost:9/" }));
    let gone = |s: &State| s.tabs.len() == 2 && s.shown().error.is_some();
    let state = rig.state("v", "the error", gone).await;
    // (Chromium itself does not connect to port 9.)
    assert_eq!(state.shown().url, "http://localhost:9/");
    for tab in [state.tab.unwrap(), one] {
        rig.ask("v", "tab.close", json!({ "tab": tab }));
    }
    rig.state("v", "no tab", |s| s.tabs.is_empty() && s.tab.is_none()).await;
    assert!(s.asked.lock().unwrap().iter().filter(|p| *p == "/two").count() >= 2);
    // As many as a session may have.
    for _ in 0..20 {
        rig.ask("v", "tab.add", json!({}));
    }
    rig.ask("v", "tab.add", json!({}));
    let refused = |m: &DaemonToHub| {
        matches!(m, DaemonToHub::BrowserRefused { message, .. } if message == "browser.tab.add").then_some(())
    };
    rig.until("no more tabs", refused).await;
    rig.state("v", "twenty tabs", |s| s.tabs.len() == 20).await;
}

#[tokio::test]
async fn the_browser_unused_for_the_longest_makes_room() {
    let rig = Rig::over(None, None);
    let ctx = &rig.browsers.ctx;
    let slot = |key: u64, live: bool, in_use: bool, ago: u64| {
        let (tx, rx) = mpsc::unbounded_channel();
        let slot = Slot {
            tx,
            live,
            in_use,
            used: Instant::now() - Duration::from_millis(ago),
            info: None,
            questions: Vec::new(),
            group: None,
        };
        ctx.slots.lock().unwrap().insert(key, slot);
        rx
    };
    let mut told: Vec<_> = (0..MAX_RUNNING as u64)
        .map(|k| slot(k, true, k == 0, 100 - k))
        .collect();
    told.push(slot(100, false, false, 0));
    // The longest unused but the first, which is in use.
    assert!(ctx.take_room(100));
    let rested: Vec<usize> = (0..told.len())
        .filter(|k| matches!(told[*k].try_recv(), Ok(Msg::Rest)))
        .collect();
    assert_eq!(rested, [1]);
    // It has its room already.
    assert!(ctx.take_room(100));
    for s in ctx.slots.lock().unwrap().values_mut() {
        s.in_use = true;
    }
    assert!(!ctx.take_room(1));
}
