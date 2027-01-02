// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The notifications made of the hooks for the screens connected directly, as the Gasho server makes them (Gasho.Hub's
// go/internal/relay/notify.go): which ones there are, in what words, and which are left out.
use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};

use crate::js;
use crate::util::non_empty;

use super::commands::cut;

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}

/// What a session is called in a notification.
fn label(session: &Value, session_id: &str) -> String {
    if let Some(name) = non_empty(session, "title").or_else(|| non_empty(session, "name")) {
        return name.into();
    }
    match non_empty(session, "cwd") {
        Some(cwd) => Path::new(cwd)
            .file_name()
            .map_or(cwd.into(), |n| n.to_string_lossy().into()),
        None => session_id.chars().take(8).collect(),
    }
}

/// What a plugin says of the end of a turn (HookEvent.notification): its id, a title and a body.
fn said_by_plugin(event: &Value) -> Option<(String, String, Option<String>)> {
    let n = &event["notification"];
    let (plugin, title) = (n["plugin"].as_str()?, js::trim(n["title"].as_str()?));
    let body = js::trim(text(n, "body"));
    (!title.is_empty()).then(|| {
        (
            cut(plugin, 32),
            cut(title, 120),
            (!body.is_empty()).then(|| cut(body, 300)),
        )
    })
}

/// The notification of a hook `event` of a session (null when it is not known), if it makes one.
pub fn of(machine: &str, event: &Value, session: &Value, id: String) -> Option<Value> {
    let session_id = text(event, "sessionId");
    let name = label(session, session_id);
    let summary = || non_empty(event, "summary").map(str::to_string);
    let mut plugin = None;
    let (kind, title, body) = match (text(event, "event"), text(event, "notificationType")) {
        ("Stop", _) => match said_by_plugin(event) {
            Some((by, title, body)) => {
                plugin = Some(by);
                ("done", title, body)
            }
            None => ("done", format!("{name} の応答が終わりました"), summary()),
        },
        ("StopFailure", _) => ("error", format!("{name} がエラーで止まりました"), summary()),
        ("Notification", "permission_prompt") => {
            // Claude Code says "needs your permission" for a question or a plan too; the request it is about says which.
            let asked = session["permissionRequests"].as_array().and_then(|l| l.last());
            let asked = asked.unwrap_or(&Value::Null);
            let about = |has: &str| {
                asked
                    .get(has)
                    .and_then(|_| non_empty(asked, "summary"))
                    .map(str::to_string)
            };
            match text(asked, "toolName") {
                "AskUserQuestion" => ("permission", format!("{name} が質問しています"), about("questions")),
                "ExitPlanMode" => (
                    "permission",
                    format!("{name} が計画の承認を待っています"),
                    about("plan"),
                ),
                _ => ("permission", format!("{name} が権限の確認を待っています"), summary()),
            }
        }
        ("Notification", "idle_prompt") => ("idle", format!("{name} が入力を待っています"), summary()),
        _ => return None,
    };
    let mut n = json!({
        "id": id, "machine": machine, "sessionId": session_id, "at": event["at"], "read": false,
        "kind": kind, "title": title,
    });
    if let Some(body) = body {
        n["body"] = body.into();
    }
    if let Some(plugin) = plugin {
        n["plugin"] = plugin.into();
    }
    Some(n)
}

#[derive(Default)]
struct Told {
    /// It was said to wait for input (a Stop, StopFailure or idle_prompt) since it last did anything.
    waits: bool,
    /// The turn going on began with a prompt Claude Code sent by itself (HookEvent.automatic).
    automatic: bool,
    /// The id of its last notification.
    last: String,
}

/// Which notifications are left out: a second one of a session that waits, and the end of a turn nobody asked for while
/// the one before is not read.
#[derive(Default)]
pub struct Gate {
    sessions: HashMap<String, Told>,
}

impl Gate {
    /// Whether the notification `n` of the hook `event`, if it makes one, is to be told. `unread`: whether the
    /// notification of an id is there and not read.
    pub fn pass(&mut self, event: &Value, n: Option<&Value>, unread: impl Fn(&str) -> bool) -> bool {
        let session = text(event, "sessionId");
        let name = text(event, "event");
        if name == "SessionEnd" {
            self.sessions.remove(session);
            return n.is_some();
        }
        let s = self.sessions.entry(session.into()).or_default();
        let mut send = n.is_some();
        match name {
            "UserPromptSubmit" => {
                s.waits = false;
                s.automatic = event["automatic"] == true;
            }
            "Stop" | "StopFailure" => {
                let plugin = n.is_some_and(|n| n.get("plugin").is_some());
                if name == "Stop" && !plugin && s.automatic && !s.last.is_empty() && unread(&s.last) {
                    send = false;
                }
                s.automatic = false;
                s.waits = true;
            }
            "Notification" if text(event, "notificationType") == "idle_prompt" => {
                send &= !s.waits;
                s.waits = true;
            }
            _ => s.waits = false,
        }
        if let Some(n) = n.filter(|_| send) {
            s.last = text(n, "id").into();
        }
        send
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: &str) -> Value {
        json!({ "sessionId": "s1", "event": event, "at": 5, "summary": "できました" })
    }

    fn idle() -> Value {
        json!({ "sessionId": "s1", "event": "Notification", "notificationType": "idle_prompt", "at": 6 })
    }

    #[test]
    fn a_notification_names_its_session_and_says_what_it_waits_for() {
        let session = json!({ "sessionId": "s1", "title": "直す", "cwd": "/w/repo" });
        let n = of("m", &hook("Stop"), &session, "n1".into()).unwrap();
        assert_eq!(
            n,
            json!({ "id": "n1", "machine": "m", "sessionId": "s1", "at": 5, "read": false, "kind": "done",
                "title": "直す の応答が終わりました", "body": "できました" })
        );
        let asks = json!({ "sessionId": "s1", "cwd": "/w/repo", "permissionRequests":
            [{ "id": "p", "toolName": "AskUserQuestion", "summary": "どちら", "questions": [] }] });
        let asked = json!({ "sessionId": "s1", "event": "Notification", "notificationType": "permission_prompt" });
        let n = of("m", &asked, &asks, "n2".into()).unwrap();
        assert_eq!(
            (&n["title"], &n["body"]),
            (&json!("repo が質問しています"), &json!("どちら"))
        );
        assert!(of("m", &hook("PreToolUse"), &session, "n3".into()).is_none());
    }

    #[test]
    fn a_session_that_waits_is_told_once_and_the_end_of_an_automatic_turn_not_while_the_last_is_unread() {
        let mut gate = Gate::default();
        let made = |id: &str| json!({ "id": id });
        assert!(gate.pass(&hook("Stop"), Some(&made("a")), |_| false));
        assert!(!gate.pass(&idle(), Some(&made("b")), |_| false));
        let automatic = json!({ "sessionId": "s1", "event": "UserPromptSubmit", "automatic": true });
        assert!(!gate.pass(&automatic, None, |_| false));
        assert!(!gate.pass(&hook("Stop"), Some(&made("c")), |id| id == "a"));
        gate.pass(&automatic, None, |_| false);
        assert!(gate.pass(&hook("Stop"), Some(&made("d")), |_| false));
        gate.pass(&automatic, None, |_| false);
        assert!(gate.pass(&hook("StopFailure"), Some(&made("e")), |_| true));
    }
}
