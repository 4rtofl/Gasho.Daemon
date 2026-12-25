// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML of replies with a real Chromium, as an app uses it: messages in, messages out. The numbers are those of the
// conditions of 4rtofl/Gasho.Daemon#521. In CI the machine must have a Chromium; elsewhere, without one, the tests that
// need it say so and pass.
use std::collections::HashMap;
use std::path::PathBuf;

use gasho_protocol::{HtmlBlocked, HtmlBlockedKind as Kind, HtmlPage, HtmlPageErrorKind};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;

mod draws;
mod leaks;
mod lives;
mod ways;

/// How long anything may take on a busy machine.
const WAIT: Duration = Duration::from_secs(60);
/// How long nothing is to come.
const QUIET: Duration = Duration::from_millis(1200);

#[derive(Clone, Debug)]
struct Picture {
    page: String,
    layout: i64,
    size: (i64, i64),
    top: f64,
    css: (f64, f64),
    data: String,
}

/// What an app knows of a view.
#[derive(Clone, Debug, Default)]
struct Seen {
    ready: bool,
    page: String,
    pages: Vec<HtmlPage>,
    last: Option<Picture>,
    pictures: usize,
    /// What each page was kept from.
    blocked: HashMap<String, (i64, Vec<HtmlBlocked>)>,
    closed: Option<Reason>,
    why: String,
}

impl Seen {
    fn shown(&self) -> &HtmlPage {
        self.pages.iter().find(|p| p.id == self.page).unwrap()
    }

    fn loaded(&self) -> bool {
        self.ready && self.shown().loading.is_none()
    }
}

/// The HTML of the sessions, and an app that opens views on it. It acknowledges each picture unless told not to.
struct Rig {
    htmls: Arc<ReplyHtmls>,
    got: UnboundedReceiver<DaemonToHub>,
    acks: bool,
    seen: HashMap<String, Seen>,
    /// The sessions' folder.
    work: tempfile::TempDir,
    dir: tempfile::TempDir,
    _permit: Option<tokio::sync::SemaphorePermit<'static>>,
}

struct With {
    find: FindFn,
    flags: FlagsFn,
    wall: Wall,
    limits: Limits,
}

impl Default for With {
    fn default() -> With {
        With {
            find: Box::new(|| chromium::find(Path::new("/nonexistent"))),
            flags: Box::new(|_| wall::FLAGS.iter().map(|f| f.to_string()).collect()),
            wall: Wall::default(),
            limits: Limits::default(),
        }
    }
}

impl Rig {
    fn over(w: With) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let (tx, got) = mpsc::unbounded_channel();
        let env = std::env::vars()
            .filter(|(k, _)| ["PATH", "HOME", "TMPDIR"].contains(&k.as_str()))
            .collect();
        let htmls = ReplyHtmls::with(Ctx {
            dir: dir.path().join("html"),
            env,
            find: w.find,
            flags: w.flags,
            wall: w.wall,
            limits: w.limits,
            send: Arc::new(move |m| {
                let _ = tx.send(m);
            }),
            pending: Arc::new(|| 0),
            seats: Mutex::default(),
        });
        Rig {
            htmls: Arc::new(htmls),
            got,
            acks: true,
            seen: HashMap::new(),
            work: tempfile::tempdir().unwrap(),
            dir,
            _permit: None,
        }
    }

    /// With this machine's Chromium. A few run at a time.
    async fn with(w: With) -> Option<Rig> {
        static RUNNING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
        if crate::browser::no_chromium() {
            return None;
        }
        let permit = RUNNING.acquire().await.ok();
        let mut rig = Rig::over(w);
        rig._permit = permit;
        Some(rig)
    }

    async fn new() -> Option<Rig> {
        Rig::with(With::default()).await
    }

    fn write(&self, file: &str, text: impl AsRef<[u8]>) {
        let file = self.work.path().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    /// The ticket of the file or folder `asked`, in the reply of the session `s`.
    fn put(&self, asked: &str) -> String {
        let line = self.htmls.put("s", self.work.path(), asked).unwrap().line;
        line["[html:".len()..line.len() - 1].to_string()
    }

    /// The ticket of a page of this text.
    fn ticket(&self, html: &str) -> String {
        self.write("page.html", html);
        self.put("page.html")
    }

    fn message(&self, v: Value) {
        let m: HubToDaemon = serde_json::from_value(v).unwrap();
        assert_eq!(self.htmls.on_message(m), None);
    }

    /// A message `html.<kind>` of the view, with `more`.
    fn ask(&self, view: &str, kind: &str, more: Value) {
        let mut m = json!({ "type": format!("html.{kind}"), "view": view });
        for (k, v) in more.as_object().unwrap() {
            m[k] = v.clone();
        }
        self.message(m);
    }

    /// Asks for a view of the ticket of the session `s`, with `more`: 700 by 400, a card of which the top 400 px are
    /// seen, dark.
    fn open_as(&self, view: &str, ticket: &str, more: Value) {
        let mut m = json!({ "type": "html.layout", "view": view, "layout": 1, "place": "card", "width": 700, "height": 400, "scale": 1,
            "range": { "top": 0, "height": 400 } });
        for (k, v) in more.as_object().unwrap() {
            m[k] = v.clone();
        }
        let HubToDaemon::HtmlLayout {
            height,
            layout,
            place,
            range,
            scale,
            width,
            ..
        } = serde_json::from_value(m).unwrap()
        else {
            panic!("not a layout");
        };
        let there = self.htmls.open(Asked {
            view: view.into(),
            session: "s".into(),
            ticket: ticket.into(),
            page: None,
            layout: Layout::new(layout, place, width, height, scale, range),
            theme: HtmlTheme::Dark,
        });
        assert!(there, "no such ticket");
    }

    /// Opens a card, and waits until its page has come and is measured.
    async fn open(&mut self, view: &str, ticket: &str) -> Seen {
        self.open_as(view, ticket, json!({}));
        self.opened(view).await;
        self.until(view, "the page", |s| s.loaded() && s.shown().height.is_some())
            .await
    }

    /// Waits for the answer to an html.open: nothing that is known of an earlier view of this name counts from then on.
    async fn opened(&mut self, view: &str) {
        self.first("html.opened", |m| {
            matches!(m, DaemonToHub::HtmlOpened { view: v, .. } if v == view).then_some(())
        })
        .await;
    }

    /// One page of this text in the view `v`.
    async fn page(html: &str) -> Option<Rig> {
        let mut rig = Rig::new().await?;
        let ticket = rig.ticket(html);
        rig.open("v", &ticket).await;
        Some(rig)
    }

    fn input(&self, view: &str, input: Value) {
        let page = self.seen[view].page.clone();
        self.ask(view, "input", json!({ "page": page, "input": input }));
    }

    fn click(&self, view: &str, x: f64, y: f64) {
        for action in ["move", "down", "up"] {
            self.input(
                view,
                json!({ "type": "mouse", "action": action, "x": x, "y": y, "button": "left" }),
            );
        }
    }

    fn key(&self, view: &str, key: &str) {
        for action in ["down", "up"] {
            self.input(
                view,
                json!({ "type": "key", "action": action, "key": key, "code": key }),
            );
        }
    }

    fn note(&mut self, m: &DaemonToHub) {
        match m {
            DaemonToHub::HtmlFrame {
                view,
                page,
                layout,
                seq,
                width,
                height,
                top,
                css_width,
                css_height,
                data,
                ..
            } => {
                if self.acks {
                    self.ask(view, "frame.ack", json!({ "seq": seq.0 }));
                }
                let seen = self.seen.entry(view.clone()).or_default();
                assert_eq!(*page, seen.page, "a picture of a page that html.state did not name");
                seen.pictures += 1;
                seen.last = Some(Picture {
                    page: page.clone(),
                    layout: layout.0,
                    size: (width.0, height.0),
                    top: *top,
                    css: (*css_width, *css_height),
                    data: data.clone(),
                });
            }
            DaemonToHub::HtmlState {
                view,
                status,
                pages,
                page,
                ..
            } => {
                let seen = self.seen.entry(view.clone()).or_default();
                seen.ready = *status == gasho_protocol::DaemonToHubStatus::Ready;
                (seen.pages, seen.page) = (pages.clone(), page.clone());
            }
            DaemonToHub::HtmlBlocked {
                view,
                page,
                count,
                targets,
            } => {
                let seen = self.seen.entry(view.clone()).or_default();
                seen.blocked.insert(page.clone(), (count.0, targets.clone()));
            }
            DaemonToHub::HtmlClosed { view, reason, error } => {
                let seen = self.seen.entry(view.clone()).or_default();
                (seen.closed, seen.why) = (Some(*reason), error.clone());
            }
            DaemonToHub::HtmlOpened { view, reason, error } => {
                self.seen.insert(view.clone(), Seen::default());
                let seen = self.seen.get_mut(view).unwrap();
                (seen.closed, seen.why) = (*reason, error.clone().unwrap_or_default());
            }
            _ => {}
        }
    }

    /// The next message, within `wait`.
    async fn next(&mut self, wait: Duration) -> Option<DaemonToHub> {
        let m = tokio::time::timeout(wait, self.got.recv()).await.ok()??;
        self.note(&m);
        Some(m)
    }

    /// The first message, of those from now on, that `f` takes.
    async fn first<T>(&mut self, what: &str, mut f: impl FnMut(&DaemonToHub) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        while let Some(m) = self.next(end - Instant::now()).await {
            if let Some(found) = f(&m) {
                return found;
            }
        }
        panic!("never came: {what}; {}", self.told());
    }

    /// Waits until what is known of the view is as `f` wants it.
    async fn until(&mut self, view: &str, what: &str, f: impl Fn(&Seen) -> bool) -> Seen {
        let end = Instant::now() + WAIT;
        loop {
            if let Some(s) = self
                .seen
                .get(view)
                .filter(|s| !s.pages.is_empty() || s.closed.is_some())
                && f(s)
            {
                return s.clone();
            }
            if self.next(end - Instant::now()).await.is_none() {
                panic!("never came: {what}; {}", self.told());
            }
        }
    }

    /// What is known of the views, without the pictures.
    fn told(&self) -> String {
        let mut seen = self.seen.clone();
        for p in seen.values_mut().filter_map(|s| s.last.as_mut()) {
            p.data.truncate(20);
        }
        format!("{seen:?}")
    }

    /// The messages that come until no picture has for a while. (One comes at each blink of a caret: never while a field
    /// has the focus.)
    async fn settle(&mut self) -> Vec<DaemonToHub> {
        let end = Instant::now() + WAIT;
        let mut out = Vec::new();
        while let Some(m) = self.next(QUIET).await {
            assert!(Instant::now() < end, "it never settles: {}", self.told());
            out.push(m);
        }
        out
    }

    /// The text that is selected in the page that the view shows.
    async fn selection(&mut self, view: &str) -> String {
        let page = self.seen[view].page.clone();
        self.ask(view, "selection.get", json!({ "requestId": view, "page": page }));
        self.first("html.selection", |m| match m {
            DaemonToHub::HtmlSelection {
                request_id,
                text,
                error,
                ..
            } if request_id == view => {
                assert_eq!(*error, None);
                Some(text.clone())
            }
            _ => None,
        })
        .await
    }

    /// Waits until the text that the page has selected (says) is as `f` wants it.
    async fn says(&mut self, view: &str, what: &str, f: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + WAIT;
        loop {
            let text = self.selection(view).await;
            if f(&text) {
                return text;
            }
            assert!(Instant::now() < end, "never said: {what}; it says {text:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// The processes that have this rig's folder in their arguments.
    fn processes(&self) -> Vec<i32> {
        let dir = self.dir.path().file_name().unwrap().to_str().unwrap();
        let out = std::process::Command::new("pgrep").args(["-f", dir]).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        out.lines().filter_map(|l| l.trim().parse().ok()).collect()
    }

    /// What is in a folder of its own.
    fn kept(&self, folder: &str) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.dir.path().join("html").join(folder));
        all.into_iter().flatten().flatten().map(|e| e.path()).collect()
    }
}

/// A script that has the page say `text` (an expression): as what is selected, which an app may ask for.
fn say(text: &str) -> String {
    format!(
        "{{ let p = document.getElementById('said') ?? document.body.appendChild(Object.assign(document.createElement('p'), \
         {{ id: 'said' }})); p.textContent = {text}; getSelection().selectAllChildren(p); }}"
    )
}

/// The colour of a picture at a place of what it shows.
fn colour(p: &Picture, x: f64, y: f64) -> [u8; 3] {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&p.data).unwrap();
    let cursor = zune_jpeg::zune_core::bytestream::ZCursor::new(&bytes);
    let pixels = zune_jpeg::JpegDecoder::new(cursor).decode().unwrap();
    let fine = p.size.0 as f64 / p.css.0;
    let (x, y) = ((x * fine) as usize, ((y - p.top) * fine) as usize);
    let at = (y * p.size.0 as usize + x) * 3;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

/// Whether the last picture of the view is about this colour at a place of the page.
fn is(s: &Seen, x: f64, y: f64, want: [u8; 3]) -> bool {
    s.last.as_ref().is_some_and(|p| {
        let inside = y >= p.top && y < p.top + p.css.1;
        inside && colour(p, x, y).iter().zip(want).all(|(a, b)| a.abs_diff(b) < 24)
    })
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];
