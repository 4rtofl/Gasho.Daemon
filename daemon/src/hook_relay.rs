// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Passes Claude Code's hooks on to the Gasho server (hook-relay.ts). A Stop first asks the plugins' daemon parts what
// to say of it (onSessionStop, plugin API 1.15); the hooks of that session that come meanwhile wait behind it, so that
// the Gasho server hears them in the order they happened: a prompt overtaking the Stop before it would look like a turn
// that ended.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{HookEvent, PluginStopNotification};

type Held = Shared<BoxFuture<'static, ()>>;
type Ask = Arc<dyn Fn(String) -> BoxFuture<'static, Option<PluginStopNotification>> + Send + Sync>;

pub struct HookRelay {
    send: Arc<dyn Fn(HookEvent) + Send + Sync>,
    /// Whether any daemon part may have something to say.
    asks: Arc<dyn Fn() -> bool + Send + Sync>,
    /// What the daemon parts say of the session that stopped; they are given a limited time.
    ask: Ask,
    /// By session: the hooks being held back, until the last of them is sent.
    held: Mutex<HashMap<String, (u64, Held)>>,
    serial: Mutex<u64>,
}

impl HookRelay {
    pub fn new(
        send: Arc<dyn Fn(HookEvent) + Send + Sync>,
        asks: Arc<dyn Fn() -> bool + Send + Sync>,
        ask: Ask,
    ) -> Arc<Self> {
        Arc::new(HookRelay {
            send,
            asks,
            ask,
            held: Mutex::new(HashMap::new()),
            serial: Mutex::new(0),
        })
    }

    pub fn pass(self: &Arc<Self>, ev: HookEvent) {
        let mut held = self.held.lock().unwrap();
        let before = held.get(&ev.session_id).map(|(_, h)| h.clone());
        let asking = ev.event == "Stop" && (self.asks)();
        if before.is_none() && !asking {
            drop(held);
            (self.send)(ev);
            return;
        }
        let serial = {
            let mut s = self.serial.lock().unwrap();
            *s += 1;
            *s
        };
        let me = self.clone();
        let session = ev.session_id.clone();
        let key = session.clone();
        let task = tokio::spawn(async move {
            if let Some(b) = before {
                b.await;
            }
            // A plugin that says nothing leaves the Stop as it is: Gasho's own notification goes out.
            let ev = if asking {
                let notification = (me.ask)(ev.session_id.clone()).await;
                HookEvent {
                    notification: notification.or(ev.notification.clone()),
                    ..ev
                }
            } else {
                ev
            };
            (me.send)(ev);
            let mut held = me.held.lock().unwrap();
            if held.get(&session).is_some_and(|(s, _)| *s == serial) {
                held.remove(&session);
            }
        });
        let done = async move {
            let _ = task.await;
        }
        .boxed()
        .shared();
        held.insert(key, (serial, done));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gasho_protocol::Int;
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn hook(event: &str, session: &str) -> HookEvent {
        HookEvent {
            at: Int(0),
            automatic: None,
            cwd: None,
            event: event.into(),
            notification: None,
            notification_type: None,
            session_id: session.into(),
            summary: None,
            tool_name: None,
        }
    }

    #[tokio::test]
    async fn the_hooks_after_a_stop_wait_for_what_the_plugins_say() {
        let (tx, mut sent) = mpsc::unbounded_channel();
        let relay = HookRelay::new(
            Arc::new(move |e: HookEvent| {
                let _ = tx.send(e);
            }),
            Arc::new(|| true),
            Arc::new(|id: String| {
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    (id == "a").then(|| PluginStopNotification {
                        body: None,
                        plugin: "p".into(),
                        title: "done".into(),
                    })
                })
            }),
        );
        relay.pass(hook("Stop", "a"));
        relay.pass(hook("UserPromptSubmit", "a"));
        // Another session's hooks do not wait.
        relay.pass(hook("UserPromptSubmit", "b"));
        relay.pass(hook("Stop", "b"));
        let mut got = Vec::new();
        for _ in 0..4 {
            let e = sent.recv().await.unwrap();
            got.push((e.session_id, e.event, e.notification.map(|n| n.title)));
        }
        let s = |a: &str, b: &str, c: Option<&str>| (a.to_string(), b.to_string(), c.map(str::to_string));
        // Another session's prompt went first; the Stops waited for the plugins, each session's hooks in their order.
        assert_eq!(got[0], s("b", "UserPromptSubmit", None));
        let of = |id: &str| got.iter().filter(|g| g.0 == id).cloned().collect::<Vec<_>>();
        assert_eq!(
            of("a"),
            vec![s("a", "Stop", Some("done")), s("a", "UserPromptSubmit", None)]
        );
        assert_eq!(of("b"), vec![s("b", "UserPromptSubmit", None), s("b", "Stop", None)]);
        // Once sent, a session's hooks pass at once again.
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(relay.held.lock().unwrap().is_empty());
    }

    // hook-relay.test.ts:43. A plugin's onSessionStop that fails is logged and answered as nothing by
    // PluginRunner::session_stop, so the relay is asked the same in both cases.
    #[tokio::test]
    async fn a_stop_goes_without_a_notification_when_the_plugins_say_nothing_or_fail() {
        let (tx, mut sent) = mpsc::unbounded_channel();
        let relay = HookRelay::new(
            Arc::new(move |e: HookEvent| {
                let _ = tx.send(e);
            }),
            Arc::new(|| true),
            Arc::new(|_| Box::pin(async { None })),
        );
        relay.pass(hook("Stop", "s1"));
        let e = sent.recv().await.unwrap();
        assert_eq!(e.event, "Stop");
        assert_eq!(e.notification, None);
    }
}
