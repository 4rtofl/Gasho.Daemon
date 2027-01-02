// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions whose tab is pinned (SessionInfo.pinned, session.pin; 4rtofl/Gasho.Epic#800). gasho-daemon keeps them in pinned-sessions.json beside managed.json, so that every screen shows the
// same tabs pinned and they stay pinned when gasho-daemon restarts. Any session listed can be pinned, also one started
// outside Gasho: they are kept by id, not with what is saved of the sessions started from Gasho.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gasho_protocol::{CommandResult, SessionInfo};

use super::Daemon;
use crate::launch::{error, result};
use crate::log;
use crate::terminal::replace_private;
use crate::util::json_error;

/// At most this many ids are kept, the latest pinned last: a session that ended outside Gasho is not told of, so its
/// id stays until it is pushed out.
const MAX_PINNED: usize = 200;

/// The ids of the sessions pinned, the earliest pinned first.
pub(crate) struct Pins {
    file: PathBuf,
    ids: Mutex<Vec<String>>,
    /// Held from a change of the list until the file has it, so that the file ends with the last list. Taken before
    /// `ids`, which is free meanwhile: reading the list does not wait for the file.
    saving: Mutex<()>,
}

impl Pins {
    /// Reads `file`; none when there is none yet, or when it cannot be read (logged).
    pub(crate) fn load(file: PathBuf) -> Pins {
        let ids = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Vec<String>>(&text).unwrap_or_else(|e| {
                log!(
                    "cannot read {}; starting without the pinned tabs {}",
                    file.display(),
                    json_error(&e)
                );
                Vec::new()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log!("cannot read {}; starting without the pinned tabs {e}", file.display());
                Vec::new()
            }
        };
        Pins {
            file,
            ids: Mutex::new(ids),
            saving: Mutex::new(()),
        }
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.ids.lock().unwrap().iter().any(|p| p == id)
    }

    /// Pins the session or unpins it, and saves the list when it changed.
    pub(crate) fn set(&self, id: &str, pinned: bool) {
        self.change(|ids| {
            let at = ids.iter().position(|p| p == id);
            match (pinned, at) {
                (true, None) => {
                    ids.push(id.to_string());
                    let over = ids.len().saturating_sub(MAX_PINNED);
                    ids.drain(..over);
                    true
                }
                (false, Some(at)) => {
                    ids.remove(at);
                    true
                }
                _ => false,
            }
        });
    }

    /// The session goes on under another id (/clear): it stays pinned.
    pub(crate) fn rekey(&self, from: &str, to: &str) {
        self.change(|ids| {
            let Some(at) = ids.iter().position(|p| p == from) else {
                return false;
            };
            ids[at] = to.to_string();
            true
        });
    }

    /// Changes the list with `f`, and saves it when `f` says it changed it. One change at a time, until it is saved.
    fn change(&self, f: impl FnOnce(&mut Vec<String>) -> bool) {
        let _one = self.saving.lock().unwrap();
        let list = {
            let mut ids = self.ids.lock().unwrap();
            if !f(&mut ids) {
                return;
            }
            ids.clone()
        };
        if let Err(e) = replace_private(&self.file, &format!("{}\n", serde_json::json!(list))) {
            log!("could not save {} {e}", self.file.display());
        }
    }
}

impl Daemon {
    /// Says which sessions are pinned.
    pub(crate) fn with_pins(&self, sessions: &mut [SessionInfo]) {
        let pins = &self.launched.pins;
        for i in sessions.iter_mut() {
            i.pinned = pins.has(&i.session_id).then_some(true);
        }
    }

    /// session.pin.
    pub(crate) fn pin(self: &Arc<Self>, session_id: &str, pinned: bool) -> CommandResult {
        // A page still open on an earlier id of a session started from Gasho (/clear) names that id.
        let id = self
            .managed()
            .find(session_id)
            .map_or_else(|| session_id.to_string(), |m| m.session_id.clone());
        let listed = self.state.lock().unwrap().tracked.contains_key(&id) || self.codex.has(&id) || self.acp_has(&id);
        if !listed {
            return error("このセッションは一覧にありません。");
        }
        self.launched.pins.set(&id, pinned);
        self.emit_sessions();
        result(true)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Barrier;

    use gasho_protocol::HubToDaemon;
    use serde_json::{Value, json};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::daemon::new_session_for_tests;
    use crate::daemon::trial::tests::{last_of, make};
    use crate::util::LOGGED;

    /// A gasho-daemon in `dir` that lists the session s1, as after its first refresh.
    fn listing(dir: &Path) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        let (d, sent) = make(dir);
        let mut s = d.state.lock().unwrap();
        s.refreshed = true;
        s.tracked.insert("s1".into(), new_session_for_tests("s1", "/x"));
        drop(s);
        (d, sent)
    }

    /// The result of session.pin, and the sessions sent before it (Null when none were).
    async fn pin(
        d: &Arc<Daemon>,
        sent: &mut UnboundedReceiver<String>,
        session_id: &str,
        pinned: bool,
    ) -> (Value, Value) {
        d.on_hub_message(HubToDaemon::SessionPin {
            request_id: "r".into(),
            session_id: session_id.into(),
            pinned,
        });
        let mut sessions = Value::Null;
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "sessions" {
                sessions = m["sessions"].clone();
            }
            if m["type"] == "command.result" {
                break (m["result"].clone(), sessions);
            }
        }
    }

    // 4rtofl/Gasho.Daemon#238
    #[tokio::test]
    async fn a_pinned_session_is_listed_as_pinned_also_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = listing(dir.path());
        let (unknown, _) = pin(&d, &mut sent, "nope", true).await;
        assert_eq!(
            unknown,
            json!({ "ok": false, "error": "このセッションは一覧にありません。" })
        );
        let (ok, sessions) = pin(&d, &mut sent, "s1", true).await;
        assert_eq!(ok["ok"], true, "{ok}");
        assert_eq!(sessions[0]["pinned"], true, "{sessions}");

        // Started again, it lists the session pinned (4rtofl/Gasho.Daemon#343: with no Beta feature to enable).
        let (d, mut sent) = listing(dir.path());
        d.emit_sessions();
        assert_eq!(last_of(&mut sent, "sessions")["sessions"][0]["pinned"], true);
        let (unpinned, sessions) = pin(&d, &mut sent, "s1", false).await;
        assert_eq!(unpinned["ok"], true, "{unpinned}");
        assert!(sessions[0].get("pinned").is_none(), "{sessions}");
    }

    // 4rtofl/Gasho.Daemon#417
    #[tokio::test]
    async fn a_session_of_qwen_code_or_of_codex_over_codex_acp_is_pinned_and_unpinned() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = listing(dir.path());
        // Listed from what was kept of them, as when gasho-daemon starts again: no agent runs.
        for (id, file, sessions) in [
            ("q1", "qwen-sessions.json", &d.qwen),
            ("c1", "codex-acp-sessions.json", &d.codex_acp),
        ] {
            let kept = json!([{ "sessionId": id, "cwd": "/x", "launchedAt": 1 }]);
            std::fs::write(dir.path().join(file), kept.to_string()).unwrap();
            sessions.load().await;
        }
        let listed = |sessions: &Value, id: &str| {
            let all = sessions.as_array().expect("the sessions sent");
            all.iter().find(|s| s["sessionId"] == id).expect("listed").clone()
        };
        for (id, agent) in [("q1", "qwen"), ("c1", "codex")] {
            let (ok, sessions) = pin(&d, &mut sent, id, true).await;
            assert_eq!(ok, json!({ "ok": true }), "{agent}");
            let s = listed(&sessions, id);
            assert_eq!(s["agent"], agent);
            assert_eq!(s["pinned"], true, "{s}");
            let (ok, sessions) = pin(&d, &mut sent, id, false).await;
            assert_eq!(ok, json!({ "ok": true }), "{agent}");
            let s = listed(&sessions, id);
            assert!(s.get("pinned").is_none(), "{s}");
        }
    }

    #[test]
    fn pins_are_kept_in_their_file_in_the_order_they_were_pinned() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pinned-sessions.json");
        let pins = Pins::load(file.clone());
        pins.set("a", true);
        pins.set("b", true);
        pins.set("a", true);
        pins.rekey("b", "c");
        let again = Pins::load(file.clone());
        assert!(again.has("a") && again.has("c") && !again.has("b"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"a\",\"c\"]\n");
        again.set("a", false);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"c\"]\n");
    }

    #[test]
    fn the_earliest_pinned_are_let_go_past_the_most_kept() {
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::load(dir.path().join("pinned-sessions.json"));
        for n in 0..=MAX_PINNED {
            pins.set(&n.to_string(), true);
        }
        assert!(!pins.has("0") && pins.has("1") && pins.has(&MAX_PINNED.to_string()));
    }

    // 4rtofl/Gasho.Epic#1582
    #[test]
    fn tabs_pinned_and_unpinned_at_once_are_saved_as_they_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pinned-sessions.json");
        let pins = Pins::load(file.clone());
        // Saves overlap for a moment only: over this many rounds, some do.
        for round in 1..=200 {
            let (pins, at_once) = (&pins, &Barrier::new(4));
            std::thread::scope(|threads| {
                for n in 0..4 {
                    threads.spawn(move || {
                        at_once.wait();
                        // Two are pinned while the two others are unpinned.
                        pins.set(&format!("s{n}"), (round + n) % 2 == 0);
                    });
                }
            });
            let saved = Pins::load(file.clone());
            assert_eq!(*saved.ids.lock().unwrap(), *pins.ids.lock().unwrap(), "round {round}");
        }
    }

    #[test]
    fn pins_that_cannot_be_saved_are_logged_and_kept_and_are_saved_whole_at_the_next_change() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let file = missing.join("pinned-sessions.json");
        let pins = Pins::load(file.clone());
        pins.set("a", true);
        let why = format!("could not save {} ", file.display());
        let logged = LOGGED.lock().unwrap().iter().any(|line| line.starts_with(&why));
        assert!(logged);
        assert!(pins.has("a"));

        std::fs::create_dir(&missing).unwrap();
        pins.set("b", true);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[\"a\",\"b\"]\n");
    }
}
