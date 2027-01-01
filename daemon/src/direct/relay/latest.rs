// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The latest version of gasho-daemon, as the Gasho server tells the screens of it (Gasho.Hub's go/internal/latest): they
// offer the update to it (daemon.update), which gasho-daemon does as ever (self_update.rs). Looked up where the update
// takes it from (release.rs), only while a screen is connected, and not with GASHO_LATEST_CHECK=off, as the Gasho
// server's. Nothing is said of a Gasho server's version: there is none.
use super::*;

/// "off": the version is not looked up.
const CHECK_ENV: &str = "GASHO_LATEST_CHECK";
/// How often it is looked up, and how long what was found is good for: less, for the next time not to find it young.
const EVERY: Duration = Duration::from_secs(30 * 60);
const GOOD_FOR_MS: i64 = 29 * 60_000;
/// A screen's latest.check looks it up again only this long after the last time.
const ASKED_AGAIN_MS: i64 = 15_000;

/// What is known of it: LatestVersions of protocol.ts. None: it is not looked up.
pub(super) fn start() -> Option<Value> {
    let off = std::env::var(CHECK_ENV).is_ok_and(|v| v == "off");
    (!off).then(|| json!({}))
}

impl Relay {
    /// Looks the latest version up, unless that is under way, or was done not long ago; `asked`: by a screen.
    pub(super) fn look_up_latest(&mut self, asked: bool) {
        let Some(known) = &mut self.latest else { return };
        if known["checking"] == true {
            return;
        }
        let good_for = if asked { ASKED_AGAIN_MS } else { GOOD_FOR_MS };
        if known["checkedAt"].as_i64().is_some_and(|at| now_ms() - at < good_for) {
            if asked {
                self.broadcast_latest();
            }
            return;
        }
        let Some(direct) = self.me.upgrade() else { return };
        known["checking"] = true.into();
        self.broadcast_latest();
        tokio::spawn(async move {
            let base = crate::install::releases_base();
            let found = tokio::task::spawn_blocking(move || crate::release::latest_version(&base)).await;
            let found = found.unwrap_or_else(|e| Err(e.to_string()));
            direct.relay.lock().unwrap().latest_found(found);
        });
    }

    fn latest_found(&mut self, found: Result<Option<String>, String>) {
        let Some(known) = &mut self.latest else { return };
        let mut now = json!({ "checkedAt": now_ms() });
        // The one known is kept while it cannot be read.
        let wrong = match found {
            Ok(Some(v)) => {
                now["daemon"] = v.into();
                None
            }
            Ok(None) => Some("gasho-daemon の版は、まだ公開されていません。".to_string()),
            Err(e) => Some(format!("最新の版を調べられませんでした：{e}")),
        };
        if let Some(e) = wrong {
            now["error"] = e.into();
            if let Some(v) = known.get("daemon") {
                now["daemon"] = v.clone();
            }
        }
        *known = now;
        self.broadcast_latest();
        self.after(EVERY, |r| {
            if !r.screens.is_empty() {
                r.look_up_latest(false);
            }
        });
    }

    fn broadcast_latest(&self) {
        if let Some(latest) = &self.latest {
            self.broadcast(&json!({ "type": "latest", "latest": latest }));
        }
    }
}
