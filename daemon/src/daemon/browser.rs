// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions' browsers (../browser.rs): what gasho-daemon hands them of the Gasho server's messages and of the
// sessions.
use std::sync::{Arc, OnceLock, Weak};

use gasho_protocol::{HubToDaemon, SessionInfo};

use super::Daemon;
use crate::browser::Browsers;
use crate::config::DaemonConfig;
use crate::hub_client::Hub;

/// How often the browsers are held against the lists of sessions.
pub(super) const BROWSERS_SWEEP: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) fn browsers(cfg: &DaemonConfig, hub: &Hub, me: &Arc<OnceLock<Weak<Daemon>>>) -> Arc<Browsers> {
    let (send, pending, me) = (hub.clone(), hub.clone(), me.clone());
    Arc::new(Browsers::new(
        &cfg.state_dir,
        crate::managed::own_clean_env(),
        Arc::new(move |m| send.send(m)),
        Arc::new(move || pending.pending()),
        Arc::new(move || {
            if let Some(d) = me.get().and_then(Weak::upgrade) {
                d.schedule_emit();
            }
        }),
    ))
}

impl Daemon {
    /// The messages of the views; the rest is given back.
    pub(super) fn on_browser_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let HubToDaemon::BrowserOpen {
            height,
            scale,
            session_id,
            url,
            view,
            width,
        } = m
        else {
            return self.browsers.on_message(m);
        };
        // Before anything is waited for: a browser.close may come next.
        let opening = self.browsers.begin(view);
        let d = self.clone();
        tokio::spawn(async move {
            // As a terminal finds its session.
            let mut there = d.plugin_session(&session_id).await.is_some();
            if !there {
                d.first_refresh().await;
                there = d.plugin_session(&session_id).await.is_some();
            }
            if there {
                d.browsers
                    .open_begun(opening, &session_id, (width.0, height.0, scale), url);
            } else {
                d.browsers.no_session(opening);
            }
        });
        None
    }

    pub(super) fn with_browsers(&self, sessions: &mut [SessionInfo]) {
        for s in sessions {
            s.browser = self.browsers.info(&s.session_id);
        }
    }

    /// Ends the browsers of the sessions that are over without having been removed here.
    pub(super) async fn sweep_browsers(&self) {
        self.first_refresh().await;
        for session in self.browsers.sessions() {
            let there = self.plugin_session(&session).await.is_some();
            self.browsers.seen(&session, there).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::trial::tests::{last_of, make};

    #[tokio::test]
    async fn a_view_of_no_session_is_refused_and_the_gasho_server_is_told_of_browsers() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.state.lock().unwrap().refreshed = true;
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canBrowser"], true);
        let open = json!({ "type": "browser.open", "view": "v", "sessionId": "none", "width": 800, "height": 600,
            "scale": 2 });
        d.on_hub_message(serde_json::from_value(open).unwrap());
        let mut answer = serde_json::Value::Null;
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            answer = last_of(&mut sent, "browser.opened");
            if !answer.is_null() {
                break;
            }
        }
        assert_eq!(
            (answer["view"].as_str(), answer["reason"].as_str()),
            (Some("v"), Some("noSession"))
        );
        // Nothing was made for it.
        assert!(!dir.path().join("browser").exists());
    }
    // A view that ends while its session is still looked for is not opened: it would keep a Chromium running with nobody
    // to close it.
    #[tokio::test]
    async fn a_view_closed_while_its_session_is_looked_for_opens_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let session = crate::daemon::new_session_for_tests("s", &dir.path().to_string_lossy());
        {
            let mut state = d.state.lock().unwrap();
            state.refreshed = true;
            state.tracked.insert("s".into(), session);
        }
        assert!(d.plugin_session("s").await.is_some());
        let open = |view: &str| {
            let m = json!({ "type": "browser.open", "view": view, "sessionId": "s", "width": 800, "height": 600,
                "scale": 1 });
            d.on_hub_message(serde_json::from_value(m).unwrap());
        };
        open("v");
        d.on_hub_message(serde_json::from_value(json!({ "type": "browser.close", "view": "v" })).unwrap());
        // The connection to the Gasho server ends, and the view with it.
        open("w");
        d.browsers.close_views();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(last_of(&mut sent, "browser.opened"), serde_json::Value::Null);
        assert_eq!(d.browsers.sessions(), Vec::<String>::new());
        assert!(!dir.path().join("browser").exists());
    }
}
