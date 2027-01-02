// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Keeps a WebSocket connection to the Gasho server, reconnecting with backoff (hub-client.ts).
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gasho_protocol::{CommandResult, DaemonToHub, HubToDaemon, Int, OrchestrationSettings};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::config::NoNewUrl;
use crate::log;
use crate::util::{aside, filed};

/// What a Gasho server says in words that are always the same: why it closes a machine's connection, and why it does not
/// take what /api/handover gives it. The files of the log have these, and no other words of it (`said_by_hub`).
const HUB_SAYS: [&str; 13] = [
    "hello first",
    "invalid credentials",
    "registration revoked",
    "replaced by a new connection",
    "this working server is not registered",
    "bad origin",
    "cross-origin request",
    "send application/json",
    "request too large",
    "invalid JSON",
    "the handover is not as expected",
    "internal error",
    "not found",
];

/// A reason that the Gasho server gives, in a line of the log. In words of its own it may have anything, as the name of a
/// session: then the files have only the code or the status it came with.
pub fn said_by_hub(reason: &str) -> String {
    if reason.is_empty() || HUB_SAYS.contains(&reason) {
        reason.into()
    } else {
        aside(reason)
    }
}

/// Close code the Gasho server uses for unknown or revoked registrations.
const CLOSE_INVALID_CREDENTIALS: u16 = 4001;
/// Hook events kept while disconnected, at most; and messages of what conversations gained before the first connection,
/// which are together no larger than one message may be (MAX_MESSAGE).
const MAX_QUEUED: usize = 500;
/// The most a message may be, as JSON, in bytes: the Gasho server closes the connection for one of more than 16 MB. Above
/// the 15 MB an answer of a daemon.js may be (MAX_RESULT_BYTES of the plugin SDK), with room for what goes around it.
const MAX_MESSAGE: usize = (16 << 20) - (64 << 10);
/// What goes in place of an answer larger than that, for the person: in the words of the plugin SDK, whose own check
/// comes first.
pub const ANSWER_TOO_LARGE: &str = "答えが大きすぎます（JSON にして 15MB まで）。";
/// How long a connection may take to open: what takes the TCP connection may never answer.
const OPEN_WITHIN: Duration = Duration::from_secs(30);
/// How long a connection may bring nothing before it is taken to be gone. The Gasho server pings every 30 seconds and
/// cuts a connection whose pong does not come within 30 more, so one that it keeps is never silent this long.
const SILENT_FOR: Duration = Duration::from_secs(90);

/// What the connection tells the daemon.
pub enum HubEvent {
    /// `welcome` came: what is sent from now on goes out.
    Ready,
    /// With the number of the connection it came over (Hub::connection).
    Message(Box<HubToDaemon>, u64),
    /// The Gasho server rejected the registration: no reconnecting.
    Rejected(String),
}

/// Messages, each with its size as JSON.
type Measured = VecDeque<(DaemonToHub, usize)>;

/// Sends to the Gasho server. Hook events are kept while disconnected, and what conversations gained until the first
/// connection (`send_gained`); other messages are rebuilt on reconnect.
#[derive(Clone)]
pub struct Hub {
    ready: Arc<AtomicBool>,
    /// When the Gasho server last welcomed gasho-daemon.
    since: Arc<Mutex<Option<Instant>>>,
    /// How often it did.
    connection: Arc<AtomicU64>,
    out: mpsc::UnboundedSender<String>,
    queue: Arc<Mutex<VecDeque<DaemonToHub>>>,
    /// What conversations gained before the first connection; None once it has been sent. Apart from the hook events,
    /// which the many rows of a long turn would push out.
    gained: Arc<Mutex<Option<Measured>>>,
    /// The bytes sent and not yet written to the connection: the terminals' output waits while it is much
    /// (shells.rs).
    pending: Arc<AtomicUsize>,
    /// The commands gasho-daemon runs for itself (a plugin's sessions.launch, say), by requestId: their
    /// command.result goes to whoever asked, not to the Gasho server.
    asks: Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<CommandResult>>>>,
}

impl Hub {
    /// The bytes waiting to be written to the Gasho server.
    pub fn pending(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }

    pub fn connected(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// How long it has been connected; None when it is not.
    pub fn connected_for(&self) -> Option<Duration> {
        // In this order: `since` is set before `ready`. It is None only in the tests, for one that was always there.
        self.connected()
            .then(|| self.since.lock().unwrap().map_or(Duration::MAX, |at| at.elapsed()))
    }

    /// The number of the connection, or of the last one while there is none: each has its own.
    pub fn connection(&self) -> u64 {
        self.connection.load(Ordering::SeqCst)
    }

    /// Sends the answer to what came over `connection`, if that is still the one: over another, the Gasho server would take
    /// it for the answer to something else, or to no one.
    pub fn answer_over(&self, connection: u64, m: DaemonToHub) {
        if self.connection() == connection {
            self.send(m);
        }
    }

    #[cfg(test)]
    pub fn set_connected_for_tests(&self, since: Option<Duration>) {
        *self.since.lock().unwrap() = since.map(|d| Instant::now() - d);
        if since.is_none() {
            *self.gained.lock().unwrap() = Some(VecDeque::new());
        } else {
            self.connection.fetch_add(1, Ordering::SeqCst);
        }
        self.ready.store(since.is_some(), Ordering::SeqCst);
    }

    /// The command.result of the command with `request_id`, once it is answered (Hub::send).
    pub fn ask(&self, request_id: &str) -> tokio::sync::oneshot::Receiver<CommandResult> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.asks.lock().unwrap().insert(request_id.into(), tx);
        rx
    }

    pub fn send(&self, m: DaemonToHub) {
        let m = match m {
            DaemonToHub::CommandResult { request_id, result } => {
                let asked = self.asks.lock().unwrap().remove(&request_id);
                match asked {
                    Some(tx) => {
                        let _ = tx.send(result);
                        return;
                    }
                    None => DaemonToHub::CommandResult { request_id, result },
                }
            }
            m => m,
        };
        if self.connected() {
            match serde_json::to_string(&m) {
                Ok(text) if text.len() > MAX_MESSAGE => {
                    let (kind, len) = (kind_of(&text), text.len());
                    let instead = error_in_place_of(m);
                    let what = if instead.is_some() {
                        "an error goes instead"
                    } else {
                        "it is dropped"
                    };
                    log!("hub: a message ({kind}) of {len} bytes is too large for the Gasho server: {what}");
                    if let Some(e) = instead {
                        self.send(e);
                    }
                }
                Ok(text) => {
                    let len = text.len();
                    if self.out.send(text).is_ok() {
                        self.pending.fetch_add(len, Ordering::SeqCst);
                    }
                }
                Err(e) => log!("could not write a message to the Gasho server: {e}"),
            }
        } else if matches!(m, DaemonToHub::Hook { .. }) {
            let mut q = self.queue.lock().unwrap();
            q.push_back(m);
            if q.len() > MAX_QUEUED {
                q.pop_front();
            }
        }
    }

    /// Sends what a conversation gained (transcript.append, transcript.turn). As gasho-daemon starts it learns what
    /// was said while it was away, before it is connected for the first time: that is kept until then, as a browser
    /// that has the conversation open does not read it again.
    pub fn send_gained(&self, m: DaemonToHub) {
        let mut gained = self.gained.lock().unwrap();
        if let Some(kept) = gained.as_mut() {
            let len = serde_json::to_string(&m).map_or(0, |text| text.len());
            kept.push_back((m, len));
            while kept.len() > MAX_QUEUED || kept.iter().map(|(_, len)| len).sum::<usize>() > MAX_MESSAGE {
                kept.pop_front();
            }
        } else {
            self.send(m);
        }
    }
}

/// What a connection to the Gasho server does, and the direct way (direct.rs) in place of one.
impl Hub {
    /// What is sent from now on goes out: the Gasho server welcomed gasho-daemon.
    pub fn opened(&self) {
        *self.since.lock().unwrap() = Some(Instant::now());
        self.connection.fetch_add(1, Ordering::SeqCst);
        self.ready.store(true, Ordering::SeqCst);
    }

    pub fn closed(&self) {
        self.ready.store(false, Ordering::SeqCst);
    }

    /// A message of this many bytes was taken.
    pub fn taken(&self, len: usize) {
        let _ = self
            .pending
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| Some(n.saturating_sub(len)));
    }
}

/// The type of a message, from its JSON (which starts with it).
fn kind_of(text: &str) -> &str {
    text.strip_prefix(r#"{"type":""#)
        .and_then(|t| t.split('"').next())
        .unwrap_or("?")
}

/// The same answer as an error (ANSWER_TOO_LARGE), as the Gasho server and the screens take it; none for what answers
/// nothing.
fn error_in_place_of(m: DaemonToHub) -> Option<DaemonToHub> {
    use DaemonToHub as D;
    let error = Some(ANSWER_TOO_LARGE.to_string());
    Some(match m {
        D::PluginResponse { request_id, .. } => D::PluginResponse {
            error,
            request_id,
            result: None,
        },
        D::PluginViewTree { request_id, .. } => D::PluginViewTree {
            error,
            request_id,
            revision: None,
            tree: None,
        },
        D::PluginViewResult { request_id, .. } => D::PluginViewResult {
            error,
            request_id,
            screen: None,
        },
        D::CommandResult { request_id, .. } => D::CommandResult {
            request_id,
            result: serde_json::from_value(serde_json::json!({ "ok": false, "error": ANSWER_TOO_LARGE })).ok()?,
        },
        D::TranscriptPage {
            request_id, session_id, ..
        } => D::TranscriptPage {
            entries: Vec::new(),
            error,
            request_id,
            session_id,
            start: Int(0),
            total: Int(0),
            turns: None,
        },
        D::GitGraph {
            repo,
            request_id,
            session_id,
            ..
        } => D::GitGraph {
            error,
            graph: None,
            repo,
            request_id,
            session_id,
        },
        D::Dir {
            path,
            request_id,
            session_id,
            ..
        } => D::Dir {
            dir: None,
            error,
            path,
            request_id,
            session_id,
        },
        D::File {
            path,
            request_id,
            session_id,
            ..
        } => D::File {
            error,
            file: None,
            path,
            request_id,
            session_id,
        },
        D::Media { request_id, .. } => D::Media {
            error,
            media: None,
            not_found: None,
            request_id,
        },
        D::Usage { account, agent, .. } => D::Usage {
            account,
            agent,
            antigravity: None,
            codex: None,
            error,
            usage: None,
        },
        _ => return None,
    })
}

impl Hub {
    /// Sends what conversations gained before the first connection, then the hook events kept while disconnected (once
    /// the messages that are rebuilt have gone).
    pub fn flush_queued(&self) {
        {
            // Held until all have gone: what a conversation gains meanwhile goes after them.
            let mut gained = self.gained.lock().unwrap();
            for (m, _) in gained.take().into_iter().flatten() {
                self.send(m);
            }
        }
        let queued: Vec<_> = self.queue.lock().unwrap().drain(..).collect();
        for m in queued {
            self.send(m);
        }
    }
}

/// The connection, made before it connects: what is sent meanwhile is dropped, but hook events and what conversations
/// gained (`Hub::send_gained`).
pub struct Connector {
    hub: Hub,
    out: mpsc::UnboundedReceiver<String>,
}

impl Connector {
    /// What is sent, for who takes it in place of the Gasho server (direct.rs).
    pub fn into_parts(self) -> (Hub, mpsc::UnboundedReceiver<String>) {
        (self.hub, self.out)
    }
}

pub fn new() -> (Hub, Connector) {
    let (out_tx, out) = mpsc::unbounded_channel::<String>();
    let hub = Hub {
        ready: Arc::new(AtomicBool::new(false)),
        since: Arc::default(),
        connection: Arc::default(),
        out: out_tx,
        queue: Arc::new(Mutex::new(VecDeque::new())),
        gained: Arc::new(Mutex::new(Some(VecDeque::new()))),
        pending: Arc::new(AtomicUsize::new(0)),
        asks: Default::default(),
    };
    (hub.clone(), Connector { hub, out })
}

/// A connection that is ready, with what is sent on it (for tests).
#[cfg(test)]
pub fn connected() -> (Hub, mpsc::UnboundedReceiver<String>) {
    let (hub, c) = new();
    hub.ready.store(true, Ordering::SeqCst);
    *hub.gained.lock().unwrap() = None;
    (hub, c.out)
}

/// Where to look when the Gasho server's URL does not open a WebSocket: once the screen (gasho-web) has taken over the
/// port the daemon registered with, that port answers `/.well-known/gasho-hub` with where the Gasho server went
/// (4rtofl/Gasho.Epic#4). Only a URL on the same host is taken, and not http in place of https (config::may_follow);
/// for another, the log says to register again.
pub struct Follow {
    /// The Gasho server's URL in daemon.json (http(s)://host:port).
    pub server: String,
    /// Told the Gasho server's new URL once the Gasho server there has welcomed the daemon: daemon.json is rewritten.
    pub moved: Box<dyn Fn(&str) + Send + Sync>,
}

/// Whether the Gasho server's URL opens the WebSocket: when it does, it is not looked up again (`Follow`).
pub async fn opens(server: &str) -> bool {
    let Ok(url) = crate::config::daemon_url(server) else {
        return false;
    };
    let opened = timeout(Duration::from_secs(5), tokio_tungstenite::connect_async(url)).await;
    matches!(opened, Ok(Ok(_)))
}

/// Why connections to each URL do not open, so that one that stays the same does not fill the log.
#[derive(Default)]
struct Failures(HashMap<String, (String, u32)>);

impl Failures {
    /// The line for one more failure: when why is not what it was the last time, and at every tenth time.
    fn told(&mut self, url: &str, why: &str) -> Option<String> {
        let (last, times) = self.0.entry(url.into()).or_default();
        if last != why {
            (*last, *times) = (why.into(), 0);
        }
        *times += 1;
        match *times {
            1 => Some(format!("hub: cannot connect to {url}: {why}")),
            n if n % 10 == 0 => Some(format!("hub: cannot connect to {url}: {why} ({n} times)")),
            _ => None,
        }
    }

    fn connected(&mut self) {
        self.0.clear();
    }
}

/// A message of the Gasho server's. One that is no JSON, or not one of the protocol's, is left alone (None); but
/// orchestration.settings that cannot be read stand for none, not to go on by those sent before.
fn message_of(text: &str) -> Option<HubToDaemon> {
    let e = match serde_json::from_str(text) {
        Ok(m) => return Some(m),
        Err(e) => e,
    };
    let m: serde_json::Value = serde_json::from_str(text).ok()?;
    if m["type"] != "orchestration.settings" {
        return None;
    }
    log!(
        "could not read the settings of the orchestration, so it goes by Gasho's own {}",
        aside(&e)
    );
    Some(HubToDaemon::OrchestrationSettings {
        settings: OrchestrationSettings::default(),
    })
}

/// Connects to `url` and keeps connecting; `hello` is the first message of each connection. Events go to `events`;
/// on `Ready`, the daemon sends what it rebuilds, then `flush_queued`. With `follow`, a URL that opens no WebSocket
/// is looked up again (`Follow`); without it, or when there is no answer, it keeps connecting to the same URL. A
/// connection that does not open in `OPEN_WITHIN`, or that brings nothing for `SILENT_FOR`, is left for a new one.
pub fn connect(
    c: Connector,
    url: String,
    hello: DaemonToHub,
    events: mpsc::UnboundedSender<HubEvent>,
    mut follow: Option<Follow>,
) {
    let Connector {
        hub: h,
        out: mut out_rx,
    } = c;
    let hello = serde_json::to_string(&hello).expect("hello is JSON");
    tokio::spawn(async move {
        let mut url = url;
        let mut backoff = Duration::from_secs(1);
        // The Gasho server that `/.well-known/gasho-hub` named, being tried: its URL and its WebSocket's.
        let mut trying: Option<(String, String)> = None;
        // Why the URL it named last is not followed: told once, not at each attempt.
        let mut told: Option<NoNewUrl> = None;
        let mut failures = Failures::default();
        loop {
            let target = trying.as_ref().map_or_else(|| url.clone(), |(_, ws)| ws.clone());
            let mut opened = false;
            // Why no connection was opened.
            let mut unopened: Option<String> = None;
            // What ended it, when neither end closed it.
            let mut cut = String::new();
            let close = match timeout(OPEN_WITHIN, tokio_tungstenite::connect_async(target.as_str())).await {
                Ok(Ok((ws, _))) => {
                    opened = true;
                    let (mut write, mut read) = ws.split();
                    let mut close: Option<(u16, String)> = None;
                    let mut gone_at = Instant::now() + SILENT_FOR;
                    let log_gone = || log!("hub: nothing came from {target} for {} seconds", SILENT_FOR.as_secs());
                    if write.send(Message::text(hello.clone())).await.is_ok() {
                        loop {
                            tokio::select! {
                                frame = timeout_at(gone_at, read.next()) => {
                                    let Ok(frame) = frame else {
                                        log_gone();
                                        break;
                                    };
                                    gone_at = Instant::now() + SILENT_FOR;
                                    match frame {
                                        Some(Ok(Message::Text(text))) => {
                                            let Some(msg) = message_of(&text) else { continue };
                                            if matches!(msg, HubToDaemon::Welcome) {
                                                // Anything still in the channel belongs to the connection before.
                                                while out_rx.try_recv().is_ok() {}
                                                h.pending.store(0, Ordering::SeqCst);
                                                h.opened();
                                                backoff = Duration::from_secs(1);
                                                told = None;
                                                failures.connected();
                                                log!("hub: connected to {target}");
                                                if let (Some((server, ws)), Some(f)) = (trying.take(), follow.as_mut()) {
                                                    log!("hub: the Gasho server moved from {} to {server}", f.server);
                                                    (f.moved)(&server);
                                                    f.server = server;
                                                    url = ws;
                                                }
                                                let _ = events.send(HubEvent::Ready);
                                            } else {
                                                let _ = events.send(HubEvent::Message(Box::new(msg), h.connection()));
                                            }
                                        }
                                        Some(Ok(Message::Close(frame))) => {
                                            close = frame.map(|f| (u16::from(f.code), said_by_hub(&f.reason)));
                                            break;
                                        }
                                        Some(Ok(_)) => {}
                                        Some(Err(e)) => {
                                            cut = e.to_string();
                                            break;
                                        }
                                        None => break,
                                    }
                                }
                                text = out_rx.recv(), if h.connected() => {
                                    let Some(text) = text else { return };
                                    let len = text.len();
                                    // Nothing is read while it is sent, so the limit is on this too.
                                    let sent = timeout_at(gone_at, write.send(Message::text(text))).await;
                                    // Not below 0: what the welcome above dropped was counted out already.
                                    let _ = h.pending.try_update(Ordering::SeqCst, Ordering::SeqCst, |p| Some(p.saturating_sub(len)));
                                    match sent {
                                        Ok(Ok(())) => {}
                                        Ok(Err(e)) => {
                                            cut = e.to_string();
                                            break;
                                        }
                                        Err(_) => {
                                            log_gone();
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    close
                }
                Ok(Err(e)) => {
                    unopened = Some(e.to_string());
                    None
                }
                Err(_) => {
                    unopened = Some(format!("no answer within {} seconds", OPEN_WITHIN.as_secs()));
                    None
                }
            };
            let was_ready = h.ready.swap(false, Ordering::SeqCst);
            let (code, reason) = close.unwrap_or((u16::from(CloseCode::Abnormal), String::new()));
            if was_ready {
                // stdout has the line as it was before the log had files, without it.
                log!("hub: disconnected ({code} {reason}{})", filed(&cut));
            } else {
                let why = unopened.unwrap_or_else(|| format!("closed before it was taken ({code} {reason}{cut})"));
                if let Some(line) = failures.told(&target, &why) {
                    log!("{line}");
                }
            }
            // The Gasho server that was named did not take the daemon: back to the URL in daemon.json, which is
            // left as it is.
            let named_failed = !was_ready && trying.is_some();
            if let Some((server, _)) = trying.take().filter(|_| named_failed) {
                log!("hub: {server} did not take this machine ({code} {reason}); trying {url} again");
            } else if !opened && let Some(f) = follow.as_ref() {
                let server = f.server.clone();
                let found = tokio::task::spawn_blocking(move || crate::config::discover_hub(&server))
                    .await
                    .unwrap_or_else(|e| Err(NoNewUrl::NoAnswer(e.to_string())));
                match found {
                    Ok(found) => {
                        if let Ok(ws) = crate::config::daemon_url(&found)
                            && ws != url
                        {
                            log!("hub: {} says the Gasho server is at {found}", f.server);
                            trying = Some((found, ws));
                            continue;
                        }
                    }
                    Err(NoNewUrl::NotFollowed { to, why }) => {
                        let now = NoNewUrl::NotFollowed { to: to.clone(), why };
                        if told.as_ref() != Some(&now) {
                            log!(
                                "hub: {} names {to} as the Gasho server, which gasho-daemon does not go to by itself ({}); check the Gasho server's URL and register this machine again: gasho-daemon register --server <url> --code <code>",
                                f.server,
                                why.why()
                            );
                            told = Some(now);
                        }
                    }
                    Err(NoNewUrl::NoAnswer(_)) => {}
                }
            }
            if code == CLOSE_INVALID_CREDENTIALS && !named_failed {
                let _ = events.send(HubEvent::Rejected(if reason.is_empty() {
                    "invalid credentials".into()
                } else {
                    reason
                }));
                return;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

    /// The most the Gasho server takes in a message (Gasho.Hub's go/internal/ws/ws.go).
    const HUB_LIMIT: usize = 16 << 20;

    type Log = Arc<Mutex<Vec<String>>>;

    // 4rtofl/Gasho.Daemon#507
    #[test]
    fn settings_of_the_orchestration_that_cannot_be_read_stand_for_none_and_any_other_message_is_left_alone() {
        let of = |settings: &str| message_of(&format!(r#"{{"type":"orchestration.settings","settings":{settings}}}"#));
        let none = of("{}");
        assert!(matches!(none, Some(HubToDaemon::OrchestrationSettings { .. })));
        let some = of(r#"{"roles":[{"name":"実装","effort":"high"}]}"#);
        assert_ne!(some, none);
        // What a newer Gasho server added is left out, and the rest holds.
        assert_eq!(
            of(r#"{"added":{"x":1},"roles":[{"name":"実装","effort":"high","added":1}]}"#),
            some
        );
        for wrong in [r#"{"roles":[{"effort":"high"}]}"#, r#"{"roles":"実装"}"#, "null"] {
            assert_eq!(of(wrong), none, "{wrong}");
        }
        for other in ["", "{", r#"{"type":"agent.defaults","defaults":1}"#] {
            assert_eq!(message_of(other), None, "{other}");
        }
    }

    /// A fake gasho-web: `/.well-known/gasho-hub` answers `well_known` (404 when None), and every other path, the
    /// WebSocket of the Gasho server included, 404 with JSON (as 4rtofl/Gasho.Web#8 answers). Records the paths asked.
    async fn fake_web(well_known: Option<String>) -> (String, Log) {
        fake_answers(well_known.map(|b| ("200 OK", b))).await
    }

    /// A fake gasho-web whose `/.well-known/gasho-hub` redirects to `location`.
    async fn fake_redirect(location: &str) -> (String, Log) {
        fake_answers(Some(("302 Found", location.to_string()))).await
    }

    /// `fake_web`, with the status and the body (the Location of a redirect) of its `/.well-known/gasho-hub`.
    async fn fake_answers(well_known: Option<(&'static str, String)>) -> (String, Log) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let paths: Log = Arc::default();
        let seen = paths.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut req = Vec::new();
                let mut buf = [0u8; 1024];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&req).lines().next().unwrap_or("").to_string();
                let path = line.split(' ').nth(1).unwrap_or("").to_string();
                seen.lock().unwrap().push(path.clone());
                let (status, location, body) = match (&path[..], &well_known) {
                    ("/.well-known/gasho-hub", Some((s, to))) if s.starts_with('3') => {
                        (*s, format!("location: {to}\r\n"), String::new())
                    }
                    ("/.well-known/gasho-hub", Some((s, b))) => (*s, String::new(), b.clone()),
                    _ => (
                        "404 Not Found",
                        String::new(),
                        r#"{"error":"this is gasho-web","hub":"x"}"#.to_string(),
                    ),
                };
                let res = format!(
                    "HTTP/1.1 {status}\r\n{location}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(res.as_bytes()).await;
            }
        });
        (base, paths)
    }

    /// A fake Gasho server: what each connection says is recorded, hello first, and hello is answered by `answer`, one
    /// per connection in turn (the last one again): welcome and keep it open (with no ping), welcome and read nothing
    /// more, welcome and close it once the test says so (the `Notify` returned), or close it with a code.
    #[derive(Clone, Copy)]
    enum Answer {
        Welcome,
        WelcomeThenStall,
        WelcomeThenClose,
        Close(u16),
        CloseSaying(u16, &'static str),
    }

    async fn fake_hub(answers: Vec<Answer>) -> (String, Log, Arc<tokio::sync::Notify>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let hellos: Log = Arc::default();
        let seen = hellos.clone();
        let close_now = Arc::new(tokio::sync::Notify::new());
        let closing = close_now.clone();
        tokio::spawn(async move {
            let mut n = 0;
            while let Ok((s, _)) = l.accept().await {
                let answer = answers[n.min(answers.len() - 1)];
                n += 1;
                let seen = seen.clone();
                let closing = closing.clone();
                tokio::spawn(async move {
                    // As the Gasho server: a message of more than 16 MB closes the connection.
                    let config = WebSocketConfig::default()
                        .max_message_size(Some(HUB_LIMIT))
                        .max_frame_size(Some(HUB_LIMIT));
                    let Ok(mut ws) = tokio_tungstenite::accept_async_with_config(s, Some(config)).await else {
                        return;
                    };
                    if let Some(Ok(Message::Text(t))) = ws.next().await {
                        seen.lock().unwrap().push(t.to_string());
                    }
                    let close = |code: u16, reason: &'static str| {
                        Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                            code: CloseCode::from(code),
                            reason: reason.into(),
                        }))
                    };
                    match answer {
                        Answer::Close(code) => {
                            let _ = ws.send(close(code, "")).await;
                        }
                        Answer::CloseSaying(code, reason) => {
                            let _ = ws.send(close(code, reason)).await;
                        }
                        Answer::Welcome | Answer::WelcomeThenStall | Answer::WelcomeThenClose => {
                            let _ = ws.send(Message::text(r#"{"type":"welcome"}"#)).await;
                            if matches!(answer, Answer::WelcomeThenStall) {
                                std::future::pending::<()>().await;
                            }
                            if matches!(answer, Answer::WelcomeThenClose) {
                                closing.notified().await;
                                let _ = ws.send(close(1001, "")).await;
                            }
                        }
                    }
                    while let Some(Ok(m)) = ws.next().await {
                        if let Message::Text(t) = m {
                            seen.lock().unwrap().push(t.to_string());
                        }
                    }
                });
            }
        });
        (base, hellos, close_now)
    }

    fn hello() -> DaemonToHub {
        DaemonToHub::Hello {
            machine_id: "m1".into(),
            token: "secret".into(),
            daemon_version: "1.0.12".into(),
        }
    }

    /// Connects to `server` as the daemon does with daemon.json; returns its events and the URLs it was told it moved to.
    fn start(server: &str) -> (Hub, mpsc::UnboundedReceiver<HubEvent>, Log) {
        let (hub, connector) = new();
        let (tx, rx) = mpsc::unbounded_channel();
        let moved: Log = Arc::default();
        let m = moved.clone();
        let follow = Follow {
            server: server.to_string(),
            moved: Box::new(move |s: &str| m.lock().unwrap().push(s.to_string())),
        };
        connect(
            connector,
            crate::config::daemon_url(server).unwrap(),
            hello(),
            tx,
            Some(follow),
        );
        (hub, rx, moved)
    }

    async fn next_event(rx: &mut mpsc::UnboundedReceiver<HubEvent>) -> HubEvent {
        tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("an event")
            .expect("the connection goes on")
    }

    async fn until(what: &str, f: impl Fn() -> bool) {
        for _ in 0..300 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}");
    }

    /// Moves tokio's clock on by `d`. It runs again at once: left paused, it would run ahead of the sockets.
    async fn time_passes(d: Duration) {
        tokio::time::pause();
        tokio::time::advance(d).await;
        tokio::time::resume();
    }

    fn hook(summary: String) -> DaemonToHub {
        let event = serde_json::json!({ "at": 1, "event": "Stop", "sessionId": "s1", "summary": summary });
        DaemonToHub::Hook {
            event: serde_json::from_value(event).unwrap(),
        }
    }

    // 4rtofl/Gasho.Daemon#423, 1 and 4
    #[tokio::test]
    async fn a_gasho_server_that_falls_silent_is_connected_to_again_and_gets_the_hook_events_kept_meanwhile() {
        let (hub_url, said, _) = fake_hub(vec![Answer::Welcome]).await;
        let (hub, mut rx, _) = start(&hub_url);
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        let just_now = || hub.connected_for().is_some_and(|t| t < Duration::from_secs(60));
        assert!(just_now());

        time_passes(Duration::from_secs(120)).await;
        until("the silent connection to be left", || !hub.connected()).await;
        assert_eq!(hub.connected_for(), None);
        hub.send(hook("kept".into()));

        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        assert!(hub.connected() && just_now());
        hub.flush_queued();
        until("the hook event kept", || said.lock().unwrap().len() >= 3).await;
        let said = said.lock().unwrap();
        assert!(said[1].contains(r#""type":"hello""#), "{said:?}");
        assert!(said[2].contains(r#""summary":"kept""#), "{said:?}");
    }

    fn gained(text: &str) -> DaemonToHub {
        let entry =
            serde_json::json!({ "uuid": "e", "role": "assistant", "blocks": [{ "type": "text", "text": text }] });
        DaemonToHub::TranscriptAppend {
            session_id: "s1".into(),
            entries: vec![serde_json::from_value(entry).unwrap()],
        }
    }

    /// What goes out once connected for the first time, of the messages `before` it and of one `said` as it is.
    fn sent_once_connected(before: Vec<DaemonToHub>, said: DaemonToHub) -> Vec<String> {
        let (hub, mut c) = new();
        hub.send(hook("the end".into()));
        for m in before {
            hub.send_gained(m);
        }
        hub.set_connected_for_tests(Some(Duration::ZERO));
        // Before the daemon has heard of the connection.
        hub.send_gained(said);
        hub.flush_queued();
        hub.send_gained(gained("later"));
        std::iter::from_fn(|| c.out.try_recv().ok()).collect()
    }

    // 4rtofl/Gasho.Daemon#529
    #[test]
    fn what_conversations_gained_before_the_first_connection_goes_out_in_order_ahead_of_the_hook_events() {
        let sent = sent_once_connected(vec![gained("one"), gained("two")], gained("three"));
        let words = ["one", "two", "three", "the end", "later"];
        assert_eq!(sent.len(), words.len(), "{sent:?}");
        for (m, word) in sent.iter().zip(words) {
            assert!(m.contains(word), "{word} in {m}");
        }
    }

    #[test]
    fn of_what_conversations_gained_before_the_first_connection_the_oldest_goes_past_a_number_and_a_size() {
        let many = (0..MAX_QUEUED).map(|i| gained(&format!("row {i}."))).collect();
        let sent = sent_once_connected(many, gained("last"));
        // With the hook event, which none of them pushed out, and the one said later.
        assert_eq!(sent.len(), MAX_QUEUED + 2);
        assert!(sent[0].contains("row 1."), "{}", sent[0]);
        assert!(sent[MAX_QUEUED].contains("the end"));

        let half = "x".repeat(MAX_MESSAGE / 2);
        let sent = sent_once_connected(vec![gained(&half), gained(&half)], gained("last"));
        assert_eq!(sent.len(), 4);
        assert!(sent[1].contains("last") && sent[2].contains("the end"));
    }

    // An answer that takes a while goes by it (4rtofl/Gasho.Daemon#638).
    #[tokio::test]
    async fn each_message_has_the_number_of_the_connection_it_came_over() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (hub, mut rx, _) = start(&format!("http://{}", l.local_addr().unwrap()));
        let mut numbers = Vec::new();
        for _ in 0..2 {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
            for m in [r#"{"type":"welcome"}"#, r#"{"type":"monitor.set","on":true}"#] {
                ws.send(Message::text(m)).await.unwrap();
            }
            assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
            let HubEvent::Message(_, number) = next_event(&mut rx).await else {
                panic!("no message");
            };
            assert_eq!(number, hub.connection());
            numbers.push(number);
            drop(ws);
        }
        assert_ne!(numbers[0], numbers[1]);
    }

    // 4rtofl/Gasho.Daemon#423, 1: while a message is being sent, too
    #[tokio::test]
    async fn a_gasho_server_that_falls_silent_while_a_message_is_sent_to_it_is_connected_to_again() {
        let (hub_url, _, _) = fake_hub(vec![Answer::WelcomeThenStall, Answer::Welcome]).await;
        let (hub, mut rx, _) = start(&hub_url);
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));

        // More than the sockets hold: the rest waits for the Gasho server to read.
        for _ in 0..6 {
            hub.send(hook("x".repeat(12 << 20)));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(hub.pending() > 0);

        time_passes(Duration::from_secs(120)).await;
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
    }

    /// What the Gasho server answers with `requestId` r1, and a large value in it, by the type of the answer.
    fn large_answers(large: &str) -> Vec<(&'static str, DaemonToHub)> {
        let of = |t: &'static str, mut rest: serde_json::Value| {
            rest["type"] = t.into();
            rest["requestId"] = "r1".into();
            (t, serde_json::from_value(rest).unwrap())
        };
        vec![
            of("plugin.response", serde_json::json!({ "result": large })),
            of(
                "plugin.view.tree",
                serde_json::json!({ "revision": 1, "tree": { "nodes": [{ "part": { "tag": "markdown", "val": large } }] } }),
            ),
            of(
                "plugin.view.result",
                serde_json::json!({ "screen": [{ "type": "toast", "message": large }] }),
            ),
            of(
                "command.result",
                serde_json::json!({ "result": { "ok": true, "path": large } }),
            ),
            of(
                "transcript.page",
                serde_json::json!({ "sessionId": "s1", "start": 3, "total": 9, "entries": [
                    { "uuid": "u1", "role": "user", "blocks": [{ "type": "text", "text": large }] },
                ] }),
            ),
            of(
                "file",
                serde_json::json!({ "sessionId": "s1", "path": "a.txt", "file": {
                    "path": "a.txt", "size": 1, "mtime": 1, "writable": true, "text": large,
                } }),
            ),
        ]
    }

    // 4rtofl/Gasho.Daemon#456, 1 and 2: on the connection, for every kind of answer.
    #[tokio::test]
    async fn an_answer_too_large_for_the_gasho_server_goes_as_an_error_and_the_connection_stays() {
        let (hub_url, said, _) = fake_hub(vec![Answer::Welcome]).await;
        let (hub, mut rx, _) = start(&hub_url);
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));

        // The largest a daemon.js gives (15 MB as JSON) still goes, whole.
        let whole = "x".repeat((15 << 20) - 2);
        let (_, m) = large_answers(&whole).remove(0);
        hub.send(m);
        until("the largest answer", || said.lock().unwrap().len() == 2).await;
        assert!(said.lock().unwrap()[1].len() > 15 << 20);

        let answers = large_answers(&"x".repeat(17 << 20));
        let kinds: Vec<_> = answers.iter().map(|(t, _)| *t).collect();
        for (_, m) in answers {
            hub.send(m);
        }
        until("the errors", || said.lock().unwrap().len() == 2 + kinds.len()).await;
        let said = said.lock().unwrap();
        for (t, text) in kinds.iter().zip(&said[2..]) {
            let m: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!((&m["type"], &m["requestId"]), (&(*t).into(), &"r1".into()));
            let error = if *t == "command.result" {
                assert_eq!(m["result"]["ok"], false);
                &m["result"]["error"]
            } else {
                &m["error"]
            };
            assert_eq!(error, ANSWER_TOO_LARGE, "{text}");
            assert!(text.len() < 1000, "{t}");
        }
        assert!(hub.connected());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn what_is_no_answer_and_too_large_is_dropped_and_the_log_says_its_type_and_size_only() {
        let (hub, mut out) = connected();
        hub.send(hook(format!("secret-456{}", "x".repeat(17 << 20))));
        hub.send(hook("small".into()));
        // Nothing waits for what was not sent.
        let sent = out.recv().await.unwrap();
        assert!(sent.contains(r#""summary":"small""#), "{}", sent.len());
        assert!(out.try_recv().is_err());
        assert_eq!(hub.pending(), sent.len());
        let logged = crate::util::LOGGED.lock().unwrap();
        assert!(
            logged
                .iter()
                .any(|l| l.contains("(hook)") && l.contains("bytes") && l.contains("too large")),
        );
        assert!(!logged.iter().any(|l| l.contains("secret-456")));
    }

    // 4rtofl/Gasho.Daemon#423, 2
    #[tokio::test]
    async fn a_gasho_server_that_only_pings_is_kept() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (hub, mut rx, _) = start(&format!("http://{}", l.local_addr().unwrap()));
        let (s, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
        assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        ws.send(Message::text(r#"{"type":"welcome"}"#)).await.unwrap();
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));

        // The Gasho server pings every 30 seconds; the last one comes after two that were missed.
        for wait in [30, 30, 30, 30, 85] {
            time_passes(Duration::from_secs(wait)).await;
            ws.send(Message::Ping(Default::default())).await.unwrap();
            // The pong: the ping was read before more time passes.
            let answer = ws.next().await;
            assert!(matches!(answer, Some(Ok(Message::Pong(_)))), "{answer:?}");
        }
        assert!(hub.connected_for().is_some_and(|t| t >= Duration::from_secs(205)));
    }

    // 4rtofl/Gasho.Daemon#423, 3
    #[tokio::test]
    async fn a_server_that_takes_the_connection_and_answers_nothing_is_connected_to_again() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = crate::config::daemon_url(&format!("http://{}", l.local_addr().unwrap())).unwrap();
        let (_hub, connector) = new();
        let (tx, _rx) = mpsc::unbounded_channel();
        connect(connector, url, hello(), tx, None);

        // Kept open, and never answered.
        let _first = l.accept().await.unwrap();
        time_passes(Duration::from_secs(60)).await;
        let again = tokio::time::timeout(Duration::from_secs(15), l.accept()).await;
        assert!(again.is_ok(), "it does not connect again");
    }

    #[tokio::test]
    async fn where_gasho_web_answers_it_finds_the_gasho_server_at_well_known_keeps_its_url_and_stays_with_it() {
        let (hub_url, hellos, close_now) = fake_hub(vec![Answer::WelcomeThenClose, Answer::Welcome]).await;
        let (web, paths) = fake_web(Some(format!(r#"{{"hub":"{hub_url}"}}"#))).await;
        let (hub, mut rx, moved) = start(&web);

        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        assert!(hub.connected());
        assert_eq!(*moved.lock().unwrap(), vec![hub_url.clone()]);
        // The token and the machine are the same on the new port: no registration again.
        let h: serde_json::Value = serde_json::from_str(&hellos.lock().unwrap()[0]).unwrap();
        assert_eq!(h["token"], "secret");
        assert_eq!(h["machineId"], "m1");
        close_now.notify_one();

        // Disconnected, it connects to the Gasho server's new URL, without asking gasho-web again.
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        assert_eq!(hellos.lock().unwrap().len(), 2);
        assert_eq!(*paths.lock().unwrap(), vec!["/ws/daemon", "/.well-known/gasho-hub"]);
        assert_eq!(moved.lock().unwrap().len(), 1);
    }

    /// What was logged of `what` so far.
    fn logged(what: &str) -> Vec<String> {
        let all = crate::util::LOGGED.lock().unwrap();
        all.iter().filter(|l| l.contains(what)).cloned().collect()
    }

    // 4rtofl/Gasho.Daemon#637, 8
    #[tokio::test]
    async fn why_it_cannot_connect_is_logged_once_while_it_is_the_same() {
        // A server that is no Gasho server, and a port that nothing listens on.
        let (web, paths) = fake_web(None).await;
        let closed = {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let (_web, _rx, _) = start(&web);
        let (_closed, _rx2, _) = start(&closed);
        let ws = |url: &str| crate::config::daemon_url(url).unwrap();
        let asked = || paths.lock().unwrap().iter().filter(|p| *p == "/ws/daemon").count();
        until("three attempts", || asked() >= 3).await;
        for (url, why) in [(&web, "404"), (&closed, "refused")] {
            let told = logged(&format!("hub: cannot connect to {}: ", ws(url)));
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].to_lowercase().contains(why), "{told:?}");
            // So it is in the files of the log.
            assert_eq!(crate::util::kept_with(&told[0]), told);
        }
    }

    // 4rtofl/Gasho.Daemon#637: a reason in words of its own is not kept in the files of the log, which have its code.
    #[tokio::test]
    async fn why_the_gasho_server_closed_is_kept_in_the_files_of_the_log_only_as_one_of_its_fixed_reasons() {
        const OWN: &str = "full, as of the merger with Litware";
        for (code, reason, kept) in [
            (1013, OWN, "…"),
            (1008, "hello first", "hello first"),
            (1008, "hello first, Litware", "…"),
            (4002, "replaced by a new connection", "replaced by a new connection"),
        ] {
            let (hub_url, hellos, _) = fake_hub(vec![Answer::CloseSaying(code, reason)]).await;
            let (_hub, _rx, _) = start(&hub_url);
            until("a second hello", || hellos.lock().unwrap().len() >= 2).await;
            let line = |reason: &str| {
                let url = crate::config::daemon_url(&hub_url).unwrap();
                format!("hub: cannot connect to {url}: closed before it was taken ({code} {reason})")
            };
            crate::util::assert_logged(&line(reason), &line(kept));
        }
        assert_eq!(crate::util::kept_with("Litware"), Vec::<String>::new());
    }

    // The registration is refused: the daemon ends, and says why (daemon.rs).
    #[tokio::test]
    async fn the_reason_of_a_rejection_is_told_as_it_is_and_kept_only_as_one_of_its_fixed_reasons() {
        for (reason, kept) in [
            ("invalid credentials", "invalid credentials"),
            ("gone, says Litware", "…"),
        ] {
            let (hub_url, _, _) = fake_hub(vec![Answer::CloseSaying(CLOSE_INVALID_CREDENTIALS, reason)]).await;
            let (_hub, mut rx, _) = start(&hub_url);
            let HubEvent::Rejected(told) = next_event(&mut rx).await else {
                panic!("not rejected");
            };
            assert_eq!(crate::util::shown(&told), reason);
            assert_eq!(crate::util::kept(&told), kept);
        }
    }

    // 4rtofl/Gasho.Daemon#637, 8
    #[tokio::test]
    async fn a_connection_closed_before_the_welcome_or_cut_after_it_says_why() {
        let (hub_url, hellos, _) = fake_hub(vec![Answer::Close(1013)]).await;
        let (_hub, _rx, _) = start(&hub_url);
        until("a second hello", || hellos.lock().unwrap().len() >= 2).await;
        let told = logged(&format!(
            "hub: cannot connect to {}: ",
            crate::config::daemon_url(&hub_url).unwrap()
        ));
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("1013"), "{told:?}");

        // Cut without a closing frame, as when the Gasho server dies.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (_hub, mut rx, _) = start(&format!("http://{}", l.local_addr().unwrap()));
        let (s, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
        assert!(matches!(ws.next().await, Some(Ok(Message::Text(_)))));
        ws.send(Message::text(r#"{"type":"welcome"}"#)).await.unwrap();
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        drop(ws);
        // stdout as it was before there were files of the log, which have why it was cut.
        const CUT: &str = "hub: disconnected (1006 ";
        until("why it was cut", || {
            crate::util::kept_with(CUT)
                .iter()
                .any(|l| l.len() > "hub: disconnected (1006 )".len())
        })
        .await;
        assert!(logged(CUT).iter().all(|l| l == "hub: disconnected (1006 )"));
    }

    #[test]
    fn a_reason_that_stays_is_told_again_at_every_tenth_time_and_at_once_when_it_changes() {
        let mut f = Failures::default();
        let told: Vec<_> = (0..21).filter_map(|_| f.told("ws://a", "refused")).collect();
        assert_eq!(
            told,
            [
                "hub: cannot connect to ws://a: refused",
                "hub: cannot connect to ws://a: refused (10 times)",
                "hub: cannot connect to ws://a: refused (20 times)",
            ]
        );
        assert!(f.told("ws://a", "404").is_some());
        assert!(f.told("ws://b", "404").is_some());
        assert!(f.told("ws://a", "404").is_none());
        // Once connected, the same reason is news again.
        f.connected();
        assert!(f.told("ws://a", "404").is_some());
    }

    #[tokio::test]
    async fn without_an_answer_at_well_known_it_keeps_connecting_to_the_same_url() {
        let (web, paths) = fake_web(None).await;
        let (hub, mut rx, moved) = start(&web);
        let asked = |p: &str| paths.lock().unwrap().iter().filter(|x| *x == p).count();
        until("two attempts", || asked("/ws/daemon") >= 2).await;
        assert!(asked("/.well-known/gasho-hub") >= 1);
        assert!(!hub.connected());
        assert!(rx.try_recv().is_err());
        assert!(moved.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_gasho_server_that_was_named_and_refuses_the_machine_is_not_kept_nor_does_it_stop_the_connecting() {
        let (hub_url, hellos, _) = fake_hub(vec![Answer::Close(CLOSE_INVALID_CREDENTIALS)]).await;
        let (web, paths) = fake_web(Some(format!(r#"{{"hub":"{hub_url}"}}"#))).await;
        let (_hub, mut rx, moved) = start(&web);
        let asked = |p: &str| paths.lock().unwrap().iter().filter(|x| *x == p).count();
        until("the URL in daemon.json again", || asked("/ws/daemon") >= 2).await;
        assert!(!hellos.lock().unwrap().is_empty());
        // No Rejected: the registration is not the named server's to refuse.
        assert!(rx.try_recv().is_err());
        assert!(moved.lock().unwrap().is_empty());
    }

    // 4rtofl/Gasho.Daemon#389, 1
    #[tokio::test]
    async fn a_url_on_another_host_or_with_a_user_name_is_not_connected_to_and_the_log_says_once_to_register_again() {
        // A Gasho server that would take the machine, by another name of this one, or with a user name in its URL.
        let (hub_url, hellos, _) = fake_hub(vec![Answer::Welcome]).await;
        let other_host = hub_url.replace("127.0.0.1", "localhost");
        let user_name = hub_url.replace("127.0.0.1", "me@127.0.0.1");
        let (there, asked_there) = fake_web(Some(format!(r#"{{"hub":"{hub_url}"}}"#))).await;
        let there = there.replace("127.0.0.1", "localhost");
        let webs = [
            (fake_web(Some(format!(r#"{{"hub":"{other_host}"}}"#))).await, other_host),
            (
                fake_web(Some(format!(r#"{{"hub":"{user_name}"}}"#))).await,
                hub_url.clone(),
            ),
            (fake_redirect(&format!("{there}/.well-known/gasho-hub")).await, there),
        ];
        let started: Vec<_> = webs.iter().map(|((web, _), _)| start(web)).collect();
        for (((web, paths), named), (hub, mut rx, moved)) in webs.iter().zip(started) {
            // Asked twice: it keeps connecting to the URL in daemon.json.
            let asked = |p: &str| paths.lock().unwrap().iter().filter(|x| *x == p).count();
            until("three attempts", || asked("/ws/daemon") >= 3).await;
            assert!(asked("/.well-known/gasho-hub") >= 2);
            assert!(!hub.connected());
            assert!(rx.try_recv().is_err());
            assert!(moved.lock().unwrap().is_empty(), "{named}");
            let logged = crate::util::LOGGED.lock().unwrap();
            let told: Vec<_> = logged
                .iter()
                .filter(|l| l.contains(&format!("{web} ")) && l.contains("register this machine again"))
                .collect();
            assert_eq!(told.len(), 1, "{told:?}");
            assert!(told[0].contains(&format!("{named} ")), "{told:?}");
        }
        assert!(hellos.lock().unwrap().is_empty());
        assert!(asked_there.lock().unwrap().is_empty());
    }

    // 4rtofl/Gasho.Daemon#389, 2
    #[tokio::test]
    async fn a_redirect_to_another_port_of_the_same_host_is_followed_to_the_gasho_server() {
        let (hub_url, _, _) = fake_hub(vec![Answer::Welcome]).await;
        let (there, _) = fake_web(Some(format!(r#"{{"hub":"{hub_url}"}}"#))).await;
        let (web, _) = fake_redirect(&format!("{there}/.well-known/gasho-hub")).await;
        let (_hub, mut rx, moved) = start(&web);
        assert!(matches!(next_event(&mut rx).await, HubEvent::Ready));
        assert_eq!(*moved.lock().unwrap(), vec![hub_url]);
    }

    #[tokio::test]
    async fn the_answer_at_well_known_is_the_origin_of_an_http_url_or_nothing() {
        let ask = |body: &'static str| async move {
            let (web, _) = fake_web(Some(body.to_string())).await;
            tokio::task::spawn_blocking(move || crate::config::discover_hub(&web))
                .await
                .unwrap()
        };
        assert_eq!(
            ask(r#"{"hub":"http://127.0.0.1:7742/"}"#).await.unwrap(),
            "http://127.0.0.1:7742"
        );
        assert_eq!(
            ask(r#"{"hub":"https://127.0.0.1:443"}"#).await.unwrap(),
            "https://127.0.0.1"
        );
        for bad in [
            "<!doctype html>",
            "{}",
            r#"{"hub":7742}"#,
            r#"{"hub":"nonsense"}"#,
            r#"{"hub":"ftp://box:7742"}"#,
        ] {
            assert!(ask(bad).await.is_err(), "{bad}");
        }
        let (web, _) = fake_web(None).await;
        assert!(
            tokio::task::spawn_blocking(move || crate::config::discover_hub(&web))
                .await
                .unwrap()
                .is_err()
        );
    }
}
