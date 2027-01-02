// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The sessions' browsers (../browser.rs): what gasho-daemon hands them of the Gasho server's messages and of the
// sessions, and the browser tools of the sessions' agents: a call comes over the control socket as one of the screen
// tools does (screen.rs), and only the sessions whose start asked for the tools may call them.
use std::sync::{Arc, OnceLock, Weak};

use gasho_protocol::{DaemonToHub, HubToDaemon, SessionInfo, SessionStatus};
use serde_json::Value;

use super::Daemon;
use super::busy::failed;
use crate::browser::{Browsers, QUESTION_PREFIX, tools};
use crate::config::DaemonConfig;
use crate::hub_client::Hub;
use crate::launch::result;
use crate::senju::tools::text_answer;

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
    /// The messages of the views, and the answers to what the browser tools ask; the rest is given back.
    pub(super) fn on_browser_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let m = match m {
            HubToDaemon::PermissionAnswer {
                request_id,
                session_id,
                permission_id,
                decision,
                message,
                ..
            } if permission_id.starts_with(QUESTION_PREFIX) => {
                let d = self.clone();
                tokio::spawn(async move {
                    let answered = d.browsers.answer(&session_id, &permission_id, decision, message).await;
                    let result = match answered {
                        Ok(late) => {
                            if let Some(line) = late {
                                d.tell_late(&session_id, line);
                            }
                            result(true)
                        }
                        Err(e) => failed(&e),
                    };
                    d.hub.send(DaemonToHub::CommandResult { request_id, result });
                });
                return None;
            }
            m => m,
        };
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
            let asked = self.browsers.questions(&s.session_id);
            if !asked.is_empty() {
                s.permission_requests.get_or_insert_with(Vec::new).extend(asked);
            }
            let at_work = matches!(s.status, SessionStatus::Busy | SessionStatus::Waiting);
            self.browsers.at_work(&s.session_id, at_work);
        }
    }

    /// Does what the agent of the session asks of its browser: the answer to tools/call.
    pub(super) async fn browser_tool(&self, session: &str, tool: &str, args: &Value) -> Value {
        // The words that served the tool are the caller's: whether the session was given them is known here.
        if !self.has_browser(session) {
            return text_answer("このセッションには、ブラウザーの道具がありません。", true);
        }
        let call = match tools::call_of(tool, args) {
            Ok(c) => c,
            Err(e) => return text_answer(e, true),
        };
        let answer = self.browsers.call(session, call).await;
        self.send_record(session, tool, answer.record);
        answer.result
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
    use std::sync::Arc;

    use serde_json::{Value, json};

    use super::super::Daemon;
    use super::super::trial::tests::{last_of, make};
    use crate::managed::ManagedSession;

    /// A session of Claude Code with the key "k-<id>", whose start asked for the browser tools or not.
    fn session(d: &Arc<Daemon>, id: &str, browser: bool) {
        let mut m = ManagedSession::new(id, &format!("t-{id}"), 1, "/work", "作業");
        m.browser = browser;
        d.managed().add(m);
        d.bind_screen_key(&format!("k-{id}"), id);
    }

    async fn call(d: &Arc<Daemon>, key: &str, tool: &str, args: Value) -> (bool, String) {
        let req = json!({ "op": "screen.call", "key": key, "tool": tool, "arguments": args });
        let r = d.on_control(req).await["result"].clone();
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (r["isError"] == true, text)
    }

    // 4rtofl/Gasho.Daemon#430, 9, 10 and 11
    #[tokio::test]
    async fn only_a_session_that_was_given_the_browser_tools_may_call_them_and_each_call_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canLaunchBrowser"], true);
        session(&d, "with", true);
        session(&d, "without", false);
        // Whatever its server serves, and whatever its caller says of the session.
        let args = json!({ "url": "http://localhost:1/", "session": "with", "sessionId": "with" });
        let (error, text) = call(&d, "k-without", "browser_open", args.clone()).await;
        assert!(error && text.contains("ブラウザーの道具がありません"), "{text}");
        assert!(
            call(&d, "with", "browser_open", args)
                .await
                .1
                .contains("見分けられません")
        );
        assert_eq!(d.browsers.sessions(), Vec::<String>::new());
        assert!(last_of(&mut sent, "hook").is_null());

        let (error, text) = call(&d, "k-with", "browser_open", json!({ "url": "file:///etc/passwd" })).await;
        assert!(error, "{text}");
        let hook = last_of(&mut sent, "hook")["event"].clone();
        assert_eq!(
            (&hook["event"], &hook["sessionId"]),
            (&json!("Gasho:browser.open"), &json!("with"))
        );
        assert!(hook["summary"].as_str().unwrap().contains("できなかった"), "{hook}");
        let secret = json!({ "text": "himitsu", "url": 1 });
        call(&d, "k-with", "browser_type", secret).await;
        let hook = last_of(&mut sent, "hook");
        assert!(
            hook["event"]["event"] == "Gasho:browser.type" && !hook.to_string().contains("himitsu"),
            "{hook}"
        );
    }

    // 4rtofl/Gasho.Daemon#430, 3: the question is one of the session's, and answered as they are
    #[cfg(unix)]
    #[tokio::test]
    async fn the_question_about_a_site_is_the_sessions_and_its_answer_goes_to_the_tool() {
        use std::time::Duration;
        if crate::browser::no_chromium() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        session(&d, "with", true);
        let calling = d.clone();
        let done = tokio::spawn(async move {
            call(
                &calling,
                "k-with",
                "browser_open",
                json!({ "url": "https://docs.invalid/a?token=1" }),
            )
            .await
        });
        // Not at work, as gasho-daemon's own list has it, which is sent meanwhile: else its turn would end here.
        let mut sessions = [crate::daemon::new_session_for_tests("with", "/work")];
        let mut asked = None;
        for _ in 0..3000 {
            sessions[0].permission_requests = None;
            d.with_browsers(&mut sessions);
            asked = sessions[0].permission_requests.as_ref().map(|q| q[0].clone());
            if asked.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let asked = asked.expect("nothing was asked");
        assert_eq!(asked.browser.unwrap().site, "https://docs.invalid");
        // `gasho-daemon session list --json` tells it too (4rtofl/Gasho.Epic#2066).
        let listed = json!([{ "kind": "permission", "toolName": asked.tool_name,
            "summary": "https://docs.invalid をブラウザーで開いて操作する" }]);
        assert_eq!(json!(d.listed_asks("with", &[])), listed);
        // Only the person answers it: neither an automation nor `gasho-daemon session answer` has it as Claude's
        // question (4rtofl/Gasho.Epic#1251).
        d.state
            .lock()
            .unwrap()
            .tracked
            .insert("with".into(), crate::daemon::new_session_for_tests("with", "/work"));
        assert!(d.question_of("with").is_none());
        let from_cli = json!({ "op": "session.answer", "sessionId": "with", "id": asked.id, "answers": ["許可"] });
        assert_eq!(d.on_control(from_cli).await["ok"], false);
        let answer = |id: &str| {
            json!({ "type": "permission.answer", "requestId": format!("r-{id}"), "sessionId": "with",
                "permissionId": id, "decision": "deny", "message": "見ないで" })
        };
        for id in ["browser-none", asked.id.as_str()] {
            d.on_hub_message(serde_json::from_value(answer(id)).unwrap());
        }
        let (error, text) = done.await.unwrap();
        assert!(
            error && text.contains("断りました") && text.contains("見ないで"),
            "{text}"
        );
        let (mut results, mut hook) = (std::collections::HashMap::new(), Value::Null);
        while results.len() < 2 || hook.is_null() {
            let m = tokio::time::timeout(Duration::from_secs(10), sent.recv()).await;
            let m: Value = serde_json::from_str(&m.expect("a result or the record never came").unwrap()).unwrap();
            if m["type"] == "command.result" {
                results.insert(m["requestId"].as_str().unwrap().to_string(), m["result"]["ok"] == true);
            } else if m["type"] == "hook" {
                hook = m["event"].clone();
            }
        }
        assert_eq!(
            (results["r-browser-none"], results[&format!("r-{}", asked.id)]),
            (false, true)
        );
        assert!(hook["summary"].as_str().unwrap().ends_with("→ 断られた"), "{hook}");
        assert!(!hook.to_string().contains("token"), "{hook}");
    }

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
