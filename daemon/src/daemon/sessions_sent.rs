// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What gasho-daemon sent of its sessions on the connection to the Gasho server, and what it sends next: the whole list
// (sessions), or, to a Gasho server that said it takes them (hub.features), only the sessions that changed
// (sessions.changed; 4rtofl/Gasho.Epic#927, Gasho.Hub's docs/sessions.md). The whole list is sent first on every
// connection, when the Gasho server asks for it (sessions.get), and at least every WHOLE_EVERY.
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gasho_protocol::{DaemonToHub, SessionInfo};

use super::TOKENS_EVERY;

/// What hub.features names when the Gasho server takes sessions.changed.
pub(crate) const SESSIONS_CHANGED: &str = "sessions.changed";
/// The whole list goes at least this often while only what changed goes: a Gasho server whose list went astray of the
/// daemon's has it right again.
const WHOLE_EVERY: Duration = Duration::from_secs(5 * 60);

/// What was sent of the sessions on this connection.
#[derive(Default)]
pub(crate) struct SentSessions {
    /// The ids of the sessions as sent, in the list's order, and each one's JSON.
    ids: Vec<String>,
    bodies: Vec<String>,
    /// The list sent without the tokens, and when it was sent (see TOKENS_EVERY).
    untokened: String,
    pub(super) at: Option<Instant>,
    /// The Gasho server said it takes sessions.changed on this connection (hub.features).
    takes_changed: bool,
    /// When the whole list was sent on this connection last: none yet, the next list goes whole.
    whole_at: Option<Instant>,
    /// The Gasho server asked for the whole list (sessions.get): the next list goes whole, also when nothing changed.
    whole_asked: bool,
}

impl SentSessions {
    /// A new connection (welcome): nothing was sent on it, and the Gasho server has said nothing it takes.
    pub(crate) fn forget(&mut self) {
        *self = SentSessions::default();
    }

    /// What the Gasho server said it takes (hub.features).
    pub(crate) fn features(&mut self, features: &[String]) {
        self.takes_changed = features.iter().any(|f| f == SESSIONS_CHANGED);
    }

    /// The Gasho server asked for the whole list (sessions.get).
    pub(crate) fn ask_whole(&mut self) {
        self.whole_asked = true;
    }

    /// What to send of `sessions`, the list as it is now in the order sent, and takes it as sent: none when nothing
    /// changed, or only the tokens since less than TOKENS_EVERY ago. The caller sends it before another list is taken
    /// (under the same lock): a sessions.changed is of the list taken before it.
    pub(crate) fn next(&mut self, sessions: Vec<SessionInfo>) -> Option<DaemonToHub> {
        let bodies = sessions
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let ids: Vec<String> = sessions.iter().map(|i| i.session_id.clone()).collect();
        let asked = self.whole_asked;
        // The first list on a connection goes also when it is empty: the Gasho server drops the sessions it kept.
        if !asked && self.at.is_some() && ids == self.ids && bodies == self.bodies {
            return None;
        }
        let untokened = without_tokens(&sessions);
        if !asked && untokened == self.untokened && self.at.is_some_and(|at| at.elapsed() < TOKENS_EVERY) {
            return None;
        }
        let now = Instant::now();
        // Two sessions of one id cannot be told apart in what changed: the whole list goes.
        let unique = ids.iter().collect::<HashSet<_>>().len() == ids.len();
        let whole = asked
            || !self.takes_changed
            || !unique
            || self.whole_at.is_none_or(|at| now.duration_since(at) >= WHOLE_EVERY);
        let message = if whole {
            self.whole_at = Some(now);
            self.whole_asked = false;
            DaemonToHub::Sessions { sessions }
        } else {
            let before: HashMap<&str, &str> = self
                .ids
                .iter()
                .map(String::as_str)
                .zip(self.bodies.iter().map(String::as_str))
                .collect();
            let changed = sessions
                .into_iter()
                .zip(&bodies)
                .filter(|(i, body)| before.get(i.session_id.as_str()) != Some(&body.as_str()))
                .map(|(i, _)| i)
                .collect();
            // The order and the set, only when either changed: a session added or gone always changes the set.
            DaemonToHub::SessionsChanged {
                ids: (ids != self.ids).then(|| ids.clone()),
                sessions: changed,
            }
        };
        self.ids = ids;
        self.bodies = bodies;
        self.untokened = untokened;
        self.at = Some(now);
        Some(message)
    }
}

/// The list as sent, without the tokens.
fn without_tokens(sessions: &[SessionInfo]) -> String {
    let bare: Vec<SessionInfo> = sessions
        .iter()
        .cloned()
        .map(|mut i| {
            i.tokens = None;
            i.token_hours = None;
            i
        })
        .collect();
    serde_json::to_string(&bare).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use gasho_protocol::{HubToDaemon, Int, TokenUsage};
    use serde_json::{Value, json};
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::daemon::new_session_for_tests;
    use crate::daemon::trial::tests::make;

    fn session(id: &str, active: i64) -> SessionInfo {
        let mut info = new_session_for_tests(id, "/x");
        info.last_activity_at = Some(Int(active));
        info
    }

    fn tokens(n: i64) -> TokenUsage {
        TokenUsage {
            cache_read: Int(0),
            cache_write: Int(0),
            input: Int(n),
            output: Int(0),
        }
    }

    /// The type, the ids (Null when absent) and the ids of the sessions of what `next` makes of `sessions`; Null when
    /// it makes nothing.
    fn sent(s: &mut SentSessions, sessions: &[SessionInfo]) -> Value {
        let Some(m) = s.next(sessions.to_vec()) else {
            return Value::Null;
        };
        let m = serde_json::to_value(m).unwrap();
        let of: Vec<Value> = m["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["sessionId"].clone())
            .collect();
        json!([m["type"], m.get("ids").cloned().unwrap_or(Value::Null), of])
    }

    fn taking_changed() -> SentSessions {
        let mut s = SentSessions::default();
        s.features(&[SESSIONS_CHANGED.into()]);
        s
    }

    #[test]
    fn a_gasho_server_that_did_not_say_it_takes_sessions_changed_is_sent_the_whole_list_each_time() {
        let mut s = SentSessions::default();
        let mut list = vec![session("a", 3), session("b", 2), session("c", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b", "c"]]));
        assert_eq!(sent(&mut s, &list), Value::Null);
        list[1].last_activity_at = Some(Int(4));
        list.swap(0, 1);
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["b", "a", "c"]]));
        // A feature it does not know is not sessions.changed.
        s.features(&["machine.sessions".into()]);
        list[2].title = Some("c2".into());
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["b", "a", "c"]]));
    }

    #[test]
    fn after_the_whole_list_only_the_sessions_that_changed_go_with_the_ids_only_when_the_order_or_the_set_changed() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 3), session("b", 2), session("c", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b", "c"]]));
        // One session's lastActivityAt changes, the order stays: that session only, without ids.
        list[0].last_activity_at = Some(Int(5));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["a"]]));
        assert_eq!(sent(&mut s, &list), Value::Null);
        // The order changes: the ids say it.
        list[2].last_activity_at = Some(Int(6));
        list.rotate_right(1);
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", ["c", "a", "b"], ["c"]]));
        // A session ends: the ids without it, and no session.
        list.remove(2);
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", ["c", "a"], []]));
        // A session starts: the ids, and it.
        list.insert(0, session("d", 7));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", ["d", "c", "a"], ["d"]]));
        // What is sent is the body as the whole list has it.
        let m = serde_json::to_value(s.next(vec![session("d", 8), list[1].clone(), list[2].clone()]).unwrap()).unwrap();
        assert_eq!(m["sessions"][0], serde_json::to_value(session("d", 8)).unwrap());
    }

    #[test]
    fn a_new_connection_starts_again_with_the_whole_list_until_the_gasho_server_says_it_takes_sessions_changed() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 2), session("b", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        list[0].last_activity_at = Some(Int(3));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["a"]]));

        s.forget();
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        list[0].last_activity_at = Some(Int(4));
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        // Said after the welcome: the whole list was sent on this connection, then only what changed.
        s.features(&[SESSIONS_CHANGED.into()]);
        list[1].title = Some("b2".into());
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["b"]]));

        // Said before any list was sent on the connection: the first one is whole all the same.
        s.forget();
        s.features(&[SESSIONS_CHANGED.into()]);
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
    }

    #[test]
    fn sessions_get_sends_the_whole_list_also_when_nothing_changed() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 2), session("b", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        s.ask_whole();
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        assert_eq!(sent(&mut s, &list), Value::Null);
        list[0].last_activity_at = Some(Int(3));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["a"]]));
        // Asked for while only the tokens changed since a moment ago: the whole list goes, the tokens with it.
        list[1].tokens = Some(tokens(1));
        s.ask_whole();
        let m = serde_json::to_value(s.next(list.clone()).unwrap()).unwrap();
        assert_eq!(
            (m["type"].clone(), m["sessions"][1]["tokens"]["input"].clone()),
            (json!("sessions"), json!(1))
        );
    }

    #[test]
    fn the_whole_list_goes_again_once_five_minutes_passed_since_the_last_whole_one() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 2), session("b", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        s.whole_at = Instant::now().checked_sub(WHOLE_EVERY);
        list[0].last_activity_at = Some(Int(3));
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        list[0].last_activity_at = Some(Int(4));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["a"]]));
    }

    #[test]
    fn a_change_of_the_tokens_only_waits_also_while_only_what_changed_goes() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 2), session("b", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        list[1].tokens = Some(tokens(1));
        assert_eq!(sent(&mut s, &list), Value::Null);
        s.at = Instant::now().checked_sub(TOKENS_EVERY);
        list[1].tokens = Some(tokens(2));
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["b"]]));
        // The end of the work goes at once, with the tokens held back.
        list[0].tokens = Some(tokens(3));
        assert_eq!(sent(&mut s, &list), Value::Null);
        list[0].status = gasho_protocol::SessionStatus::Idle;
        assert_eq!(sent(&mut s, &list), json!(["sessions.changed", null, ["a"]]));
    }

    #[test]
    fn the_first_list_on_a_connection_goes_also_when_it_is_empty() {
        let mut s = taking_changed();
        assert_eq!(sent(&mut s, &[]), json!(["sessions", null, []]));
        assert_eq!(sent(&mut s, &[]), Value::Null);
        s.forget();
        assert_eq!(sent(&mut s, &[]), json!(["sessions", null, []]));
    }

    #[test]
    fn sessions_of_one_id_go_in_the_whole_list() {
        let mut s = taking_changed();
        let mut list = vec![session("a", 2), session("b", 1)];
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b"]]));
        list.push(session("a", 0));
        assert_eq!(sent(&mut s, &list), json!(["sessions", null, ["a", "b", "a"]]));
    }

    /// The type, the ids and the ids of the sessions of the lists sent since the last look.
    fn lists(sent: &mut UnboundedReceiver<String>) -> Vec<Value> {
        let mut found = Vec::new();
        while let Ok(m) = sent.try_recv() {
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "sessions" || m["type"] == "sessions.changed" {
                let of: Vec<Value> = m["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["sessionId"].clone())
                    .collect();
                found.push(json!([m["type"], m.get("ids").cloned().unwrap_or(Value::Null), of]));
            }
        }
        found
    }

    #[tokio::test]
    async fn gasho_daemon_sends_what_changed_on_a_connection_whose_gasho_server_said_it_takes_it_and_the_whole_list_when_asked()
     {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let track = |id: &str, active: i64| {
            let mut s = d.state.lock().unwrap();
            s.refreshed = true;
            s.tracked.insert(id.into(), session(id, active));
        };
        track("a", 2);
        track("b", 1);
        // Without hub.features, the whole list each time, as before.
        d.on_ready();
        assert_eq!(lists(&mut sent), [json!(["sessions", null, ["a", "b"]])]);
        track("b", 3);
        d.emit_sessions();
        assert_eq!(lists(&mut sent), [json!(["sessions", null, ["b", "a"]])]);

        d.on_hub_message(HubToDaemon::HubFeatures {
            features: vec![gasho_protocol::HubFeature::SessionsChanged],
        });
        track("b", 4);
        d.emit_sessions();
        assert_eq!(lists(&mut sent), [json!(["sessions.changed", null, ["b"]])]);
        track("a", 5);
        d.emit_sessions();
        assert_eq!(lists(&mut sent), [json!(["sessions.changed", ["a", "b"], ["a"]])]);
        d.state.lock().unwrap().tracked.shift_remove("b");
        d.emit_sessions();
        assert_eq!(lists(&mut sent), [json!(["sessions.changed", ["a"], []])]);

        d.on_hub_message(HubToDaemon::SessionsGet);
        assert_eq!(lists(&mut sent), [json!(["sessions", null, ["a"]])]);

        // Connected again: the whole list, and the whole list each time until the Gasho server says it again.
        d.on_ready();
        assert_eq!(lists(&mut sent), [json!(["sessions", null, ["a"]])]);
        track("a", 6);
        d.emit_sessions();
        assert_eq!(lists(&mut sent), [json!(["sessions", null, ["a"]])]);
    }

    // It says it takes plugin.request's caller (4rtofl/Gasho.Epic#1176): a Gasho server sends a hub part's daemons.call
    // only to a working server that says so, since an older one would run it as a call of the app.
    #[tokio::test]
    async fn gasho_daemon_says_it_takes_the_caller_of_plugin_request() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let mut capabilities = Value::Null;
        while let Ok(m) = sent.try_recv() {
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "capabilities" {
                capabilities = m;
            }
        }
        assert_eq!(capabilities["canTakePluginCaller"], json!(true));
    }

    // The daemon parts' hub.call goes to the Gasho server only while it says it relays it (hub.features "plugin.hub"),
    // not by its version: an older one, which says nothing, gets none, and nor does one that says only other things.
    #[tokio::test]
    async fn hub_call_goes_to_the_gasho_server_only_while_it_says_it_relays_it() {
        let dir = tempfile::tempdir().unwrap();
        let (d, _sent) = make(dir.path());
        let w = d.plugins.component_host().unwrap().clone();
        let relays = || match w.ask_hub() {
            Some((id, _)) => {
                w.forget_hub(&id);
                true
            }
            None => false,
        };
        d.on_ready();
        assert!(!relays());
        d.on_hub_message(HubToDaemon::HubFeatures {
            features: vec![gasho_protocol::HubFeature::SessionsChanged],
        });
        assert!(!relays());
        d.on_hub_message(HubToDaemon::HubFeatures {
            features: vec![gasho_protocol::HubFeature::PluginHub],
        });
        assert!(relays());
        // Connected again: none until the Gasho server says it again.
        d.on_ready();
        assert!(!relays());
    }
}
