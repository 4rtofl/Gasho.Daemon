// Keeps a WebSocket connection to the Gasho server, reconnecting with backoff (hub-client.ts).
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gasho_protocol::{DaemonToHub, HubToDaemon};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::log;

/// Close code the Gasho server uses for unknown or revoked registrations.
const CLOSE_INVALID_CREDENTIALS: u16 = 4001;
/// Hook events kept while disconnected, at most.
const MAX_QUEUED: usize = 500;

/// What the connection tells the daemon.
pub enum HubEvent {
    /// `welcome` came: what is sent from now on goes out.
    Ready,
    Message(Box<HubToDaemon>),
    /// The Gasho server rejected the registration: no reconnecting.
    Rejected(String),
}

/// Sends to the Gasho server. Hook events are kept while disconnected; other messages are rebuilt on reconnect.
#[derive(Clone)]
pub struct Hub {
    ready: Arc<AtomicBool>,
    out: mpsc::UnboundedSender<String>,
    queue: Arc<Mutex<VecDeque<DaemonToHub>>>,
}

impl Hub {
    pub fn connected(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    pub fn send(&self, m: DaemonToHub) {
        if self.connected() {
            match serde_json::to_string(&m) {
                Ok(text) => {
                    let _ = self.out.send(text);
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
}

impl Hub {
    /// Sends the hook events kept while disconnected (once the messages that are rebuilt have gone).
    pub fn flush_queued(&self) {
        let queued: Vec<_> = self.queue.lock().unwrap().drain(..).collect();
        for m in queued {
            self.send(m);
        }
    }
}

/// The connection, made before it connects: what is sent meanwhile is dropped, hook events kept.
pub struct Connector {
    hub: Hub,
    out: mpsc::UnboundedReceiver<String>,
}

pub fn new() -> (Hub, Connector) {
    let (out_tx, out) = mpsc::unbounded_channel::<String>();
    let hub = Hub {
        ready: Arc::new(AtomicBool::new(false)),
        out: out_tx,
        queue: Arc::new(Mutex::new(VecDeque::new())),
    };
    (hub.clone(), Connector { hub, out })
}

/// A connection that is ready, with what is sent on it (for tests).
#[cfg(test)]
pub fn connected() -> (Hub, mpsc::UnboundedReceiver<String>) {
    let (hub, c) = new();
    hub.ready.store(true, Ordering::SeqCst);
    (hub, c.out)
}

/// Connects to `url` and keeps connecting; `hello` is the first message of each connection. Events go to `events`;
/// on `Ready`, the daemon sends what it rebuilds, then `flush_queued`.
pub fn connect(c: Connector, url: String, hello: DaemonToHub, events: mpsc::UnboundedSender<HubEvent>) {
    let Connector {
        hub: h,
        out: mut out_rx,
    } = c;
    let hello = serde_json::to_string(&hello).expect("hello is JSON");
    tokio::spawn(async move {
        let mut backoff = Duration::from_secs(1);
        loop {
            let close = match tokio_tungstenite::connect_async(url.as_str()).await {
                Ok((ws, _)) => {
                    let (mut write, mut read) = ws.split();
                    let mut close: Option<(u16, String)> = None;
                    if write.send(Message::text(hello.clone())).await.is_ok() {
                        loop {
                            tokio::select! {
                                frame = read.next() => match frame {
                                    Some(Ok(Message::Text(text))) => {
                                        // A message that is no JSON, or not one of the protocol's, is left alone.
                                        let Ok(msg) = serde_json::from_str::<HubToDaemon>(&text) else { continue };
                                        if matches!(msg, HubToDaemon::Welcome) {
                                            // Anything still in the channel belongs to the connection before.
                                            while out_rx.try_recv().is_ok() {}
                                            h.ready.store(true, Ordering::SeqCst);
                                            backoff = Duration::from_secs(1);
                                            log!("hub: connected to {url}");
                                            let _ = events.send(HubEvent::Ready);
                                        } else {
                                            let _ = events.send(HubEvent::Message(Box::new(msg)));
                                        }
                                    }
                                    Some(Ok(Message::Close(frame))) => {
                                        close = frame.map(|f| (u16::from(f.code), f.reason.to_string()));
                                        break;
                                    }
                                    Some(Ok(_)) => {}
                                    Some(Err(_)) | None => break,
                                },
                                text = out_rx.recv(), if h.connected() => {
                                    let Some(text) = text else { return };
                                    if write.send(Message::text(text)).await.is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    close
                }
                Err(_) => None,
            };
            let was_ready = h.ready.swap(false, Ordering::SeqCst);
            let (code, reason) = close.unwrap_or((u16::from(CloseCode::Abnormal), String::new()));
            if was_ready {
                log!("hub: disconnected ({code} {reason})");
            }
            if code == CLOSE_INVALID_CREDENTIALS {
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
