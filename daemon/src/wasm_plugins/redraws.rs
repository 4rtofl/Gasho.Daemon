// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a part asks to be drawn again (ui-host: invalidate, refresh), gathered for GATHER from the first one asked: asked
// again and again, each view, and the contributions, are told of once each time. What is asked once they are being told
// is told the next time, so that the last one always is.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::DaemonToHub;
use indexmap::IndexSet;

/// How long the redraws are gathered: as the output of a terminal is, short enough for the person not to notice.
pub const GATHER: Duration = Duration::from_millis(30);

#[derive(Default)]
struct Asked {
    /// By instance, in the order asked.
    views: IndexSet<String>,
    contributions: bool,
    /// They are told once GATHER is over.
    gathering: bool,
}

/// The redraws a part asked for.
pub struct Redraws {
    plugin: String,
    send: Arc<dyn Fn(DaemonToHub) + Send + Sync>,
    asked: Mutex<Asked>,
}

impl Redraws {
    pub fn new(plugin: String, send: Arc<dyn Fn(DaemonToHub) + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            plugin,
            send,
            asked: Mutex::default(),
        })
    }

    /// The view `instance`, which the part has.
    pub fn view(self: &Arc<Self>, instance: String) {
        self.ask(|a| {
            a.views.insert(instance);
        });
    }

    /// The part's contributions, in every app.
    pub fn contributions(self: &Arc<Self>) {
        self.ask(|a| a.contributions = true);
    }

    fn ask(self: &Arc<Self>, what: impl FnOnce(&mut Asked)) {
        {
            let mut a = self.asked.lock().unwrap();
            what(&mut a);
            if std::mem::replace(&mut a.gathering, true) {
                return;
            }
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(GATHER).await;
            me.tell();
        });
    }

    fn tell(&self) {
        // Taken before it is told: what is asked from here on is gathered anew.
        let asked = std::mem::take(&mut *self.asked.lock().unwrap());
        if asked.contributions {
            (self.send)(DaemonToHub::PluginViewRefresh {
                plugin: self.plugin.clone(),
            });
        }
        for instance in asked.views {
            (self.send)(DaemonToHub::PluginViewInvalidate {
                instance,
                plugin: self.plugin.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tokio::sync::mpsc;

    use super::*;

    fn redraws() -> (Arc<Redraws>, mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let send = move |m| {
            let _ = tx.send(serde_json::to_value(m).unwrap());
        };
        (Redraws::new("p".into(), Arc::new(send)), rx)
    }

    fn told(rx: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    fn of_view(instance: &str) -> Value {
        json!({"type": "plugin.view.invalidate", "plugin": "p", "instance": instance})
    }

    // 4rtofl/Gasho.Daemon#456, 4
    #[tokio::test(start_paused = true)]
    async fn what_is_asked_again_and_again_is_told_once_and_the_last_one_always_is() {
        let (r, mut rx) = redraws();
        for _ in 0..10_000 {
            r.view("v1".into());
            r.contributions();
            r.view("v2".into());
        }
        assert!(told(&mut rx).is_empty());
        tokio::time::sleep(GATHER * 2).await;
        let refresh = json!({"type": "plugin.view.refresh", "plugin": "p"});
        assert_eq!(told(&mut rx), [refresh, of_view("v1"), of_view("v2")]);

        // Once more after they were told: told again, and nothing more comes.
        r.view("v2".into());
        tokio::time::sleep(GATHER * 2).await;
        assert_eq!(told(&mut rx), [of_view("v2")]);
        tokio::time::sleep(GATHER * 10).await;
        assert!(told(&mut rx).is_empty());
    }

    // Asked without a pause, they are told all along, not only once it stops.
    #[tokio::test(start_paused = true)]
    async fn what_is_asked_without_a_pause_is_told_all_along() {
        let (r, mut rx) = redraws();
        for _ in 0..100 {
            r.view("v1".into());
            tokio::time::sleep(GATHER / 3).await;
        }
        let n = told(&mut rx).len();
        assert!((20..=34).contains(&n), "{n}");
    }
}
