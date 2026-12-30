// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The DevTools Protocol over --remote-debugging-pipe: JSON messages, each ended by a NUL, on two pipes that only
// Chromium and gasho-daemon hold (file descriptors 3 and 4 of Chromium). No port is opened. Only what the browser needs
// is spoken; the messages are read and written as JSON values.
//
// Chromium ends by itself once the pipes close, so none outlives a gasho-daemon that was killed.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// How long an answer may take. A page that shows a dialog, or computes without end, answers nothing.
pub const CALL_WAIT: Duration = Duration::from_secs(10);

/// What Chromium tells without being asked; `session` is the target it is about.
#[derive(Debug)]
pub struct Event {
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
}

type Answer = oneshot::Sender<Result<Value, String>>;

pub struct Cdp {
    /// None once the connection has ended.
    out: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    waiting: Mutex<HashMap<u64, Answer>>,
    next_id: AtomicU64,
}

const ENDED: &str = "Chromium との接続が切れました。";

impl Cdp {
    /// Speaks over `read` and `write`. The events end when the connection does.
    pub fn over<R, W>(read: R, mut write: W) -> (Arc<Cdp>, mpsc::UnboundedReceiver<Event>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (events_tx, events) = mpsc::unbounded_channel();
        let cdp = Arc::new(Cdp {
            out: Mutex::new(Some(out)),
            waiting: Mutex::default(),
            next_id: AtomicU64::new(1),
        });
        tokio::spawn(async move {
            while let Some(m) = out_rx.recv().await {
                if write.write_all(&m).await.is_err() || write.flush().await.is_err() {
                    break;
                }
            }
        });
        let me = cdp.clone();
        tokio::spawn(async move {
            let mut read = BufReader::with_capacity(64 * 1024, read);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match read.read_until(0, &mut buf).await {
                    Ok(n) if n > 0 && buf.last() == Some(&0) => buf.pop(),
                    _ => break,
                };
                if let Ok(m) = serde_json::from_slice::<Value>(&buf)
                    && let Some(e) = me.on_message(m)
                {
                    let _ = events_tx.send(e);
                }
            }
            me.close();
        });
        (cdp, events)
    }

    /// An answer goes to who asked; an event is given back.
    fn on_message(&self, mut m: Value) -> Option<Event> {
        if let Some(id) = m["id"].as_u64() {
            let waiting = self.waiting.lock().unwrap().remove(&id)?;
            let _ = waiting.send(match m.get("error") {
                Some(e) => Err(e["message"].as_str().unwrap_or("DevTools Protocol error").to_string()),
                None => Ok(m["result"].take()),
            });
            return None;
        }
        Some(Event {
            session: m["sessionId"].as_str().map(str::to_string),
            method: m["method"].as_str()?.to_string(),
            params: m["params"].take(),
        })
    }

    fn write(&self, session: Option<&str>, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut m = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            m["sessionId"] = s.into();
        }
        let mut bytes = m.to_string().into_bytes();
        bytes.push(0);
        let out = self.out.lock().unwrap();
        match out.as_ref().map(|o| o.send(bytes)) {
            Some(Ok(())) => Ok(id),
            _ => Err(ENDED.into()),
        }
    }

    /// Asks, and waits CALL_WAIT at most for the answer. An error names the method, never what was sent (it may be
    /// what a person typed).
    pub async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value, String> {
        self.call_within(CALL_WAIT, session, method, params).await
    }

    pub async fn call_within(
        &self,
        wait: Duration,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        let id = {
            // Held while it is written: the answer finds who asked.
            let mut waiting = self.waiting.lock().unwrap();
            let id = self.write(session, method, params)?;
            waiting.insert(id, tx);
            id
        };
        match tokio::time::timeout(wait, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(format!("{method}: {e}")),
            Ok(Err(_)) => Err(ENDED.into()),
            Err(_) => {
                self.waiting.lock().unwrap().remove(&id);
                Err(format!("{method}: ページが応答していません。"))
            }
        }
    }

    /// Asks without waiting for the answer, in the order it is called.
    pub fn tell(&self, session: Option<&str>, method: &str, params: Value) {
        let _ = self.write(session, method, params);
    }

    /// Ends the connection: Chromium's input closes, and those who wait are told.
    pub fn close(&self) {
        let mut waiting = self.waiting.lock().unwrap();
        self.out.lock().unwrap().take();
        waiting.clear();
    }
}

#[cfg(test)]
mod tests;
