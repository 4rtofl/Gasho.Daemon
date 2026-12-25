// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The HTML in the sessions' replies (../reply_html.rs): what gasho-daemon hands it of the Gasho server's messages and of
// the sessions, and the tool of the sessions' agents, whose calls come as those of the browser tools do (screen.rs).
use std::path::PathBuf;
use std::sync::Arc;

use gasho_protocol::{HtmlLayout, HubToDaemon};
use serde_json::Value;

use super::Daemon;
use crate::config::DaemonConfig;
use crate::hub_client::Hub;
use crate::reply_html::{Asked, ReplyHtmls, tools};
use crate::senju::tools::text_answer;

pub(super) fn reply_htmls(cfg: &DaemonConfig, hub: &Hub) -> Arc<ReplyHtmls> {
    let (send, pending) = (hub.clone(), hub.clone());
    let htmls = Arc::new(ReplyHtmls::new(
        &cfg.state_dir,
        crate::managed::own_clean_env(),
        Arc::new(move |m| send.send(m)),
        Arc::new(move || pending.pending()),
    ));
    // Weak: the htmls hold the connection.
    let telling = Arc::downgrade(&htmls);
    hub.before(move |m| {
        if let Some(h) = telling.upgrade() {
            h.tell_of(m);
        }
    });
    htmls
}

impl Daemon {
    /// The messages of the views; the rest is given back.
    pub(super) fn on_html_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        let HubToDaemon::HtmlOpen {
            height,
            layout,
            page,
            place,
            range,
            scale,
            session_id,
            theme,
            ticket,
            view,
            width,
        } = m
        else {
            return self.reply_htmls.on_message(m);
        };
        let asked = Asked {
            view: view.clone(),
            session: session_id.clone(),
            ticket,
            page,
            layout: HtmlLayout {
                height,
                layout,
                place,
                range,
                scale,
                width,
            },
            theme,
        };
        if self.reply_htmls.open(asked) {
            return None;
        }
        let d = self.clone();
        tokio::spawn(async move {
            // As a browser finds its session (browser.rs).
            let mut known = d.plugin_session(&session_id).await.is_some();
            if !known {
                d.first_refresh().await;
                known = d.plugin_session(&session_id).await.is_some();
            }
            d.reply_htmls.no_ticket(view, known);
        });
        None
    }

    /// Does what the agent of the session asks of html_show: the answer to tools/call.
    pub(super) async fn html_tool(&self, session: &str, args: &Value) -> Value {
        // The words that served the tool are the caller's: whether the session was given it is known here.
        if !self.has_html(session) {
            return text_answer("このセッションには、返答に HTML を置く道具がありません。", true);
        }
        let path = match tools::path_of(args) {
            Ok(p) => p.to_string(),
            Err(e) => return text_answer(e, true),
        };
        let Some(folder) = self.plugin_session(session).await.map(|s| PathBuf::from(s.cwd)) else {
            return text_answer("セッションのフォルダーが分かりません。", true);
        };
        let (htmls, id) = (self.reply_htmls.clone(), session.to_string());
        let put = tokio::task::spawn_blocking(move || htmls.put(&id, &folder, &path)).await;
        match put.unwrap_or_else(|_| Err("HTML の写しを作れませんでした。".into())) {
            Ok(put) => text_answer(tools::answer(&put), false),
            Err(e) => text_answer(e, true),
        }
    }

    /// Ends the HTML of the sessions that are over without having been removed here.
    pub(super) async fn sweep_reply_htmls(&self) {
        self.first_refresh().await;
        for session in self.reply_htmls.sessions() {
            let there = self.plugin_session(&session).await.is_some();
            self.reply_htmls.seen(&session, there).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::super::Daemon;
    use super::super::trial::tests::{last_of, make};
    use crate::managed::ManagedSession;

    /// A session of Claude Code in `cwd` with the key "k-<id>", whose start asked for the tool or not.
    fn session(d: &Arc<Daemon>, id: &str, cwd: &str, html: bool) {
        let mut m = ManagedSession::new(id, &format!("t-{id}"), 1, cwd, "作業");
        m.html = html;
        d.managed().add(m);
        d.bind_screen_key(&format!("k-{id}"), id);
        let mut state = d.state.lock().unwrap();
        state.refreshed = true;
        state
            .tracked
            .insert(id.into(), crate::daemon::new_session_for_tests(id, cwd));
    }

    async fn show(d: &Arc<Daemon>, id: &str, path: &str) -> (bool, String) {
        let req = json!({ "op": "screen.call", "key": format!("k-{id}"), "tool": "html_show",
            "arguments": { "path": path } });
        let r = d.on_control(req).await["result"].clone();
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (r["isError"] == true, text)
    }

    fn hub(d: &Arc<Daemon>, m: Value) {
        d.on_hub_message(serde_json::from_value(m).unwrap());
    }

    // 4rtofl/Gasho.Daemon#521, 1, 9 and 16: only a session that was given the tool may call it, only with what is in its
    // folder, and the ticket it gets is told with the reply it is put in
    #[tokio::test]
    async fn the_tool_gives_a_ticket_whose_pages_are_told_with_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let cwd = work.path().to_str().unwrap();
        std::fs::write(work.path().join("loan.html"), "<title>返済</title>").unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        let can = last_of(&mut sent, "capabilities");
        assert_eq!((&can["canHtml"], &can["canLaunchHtml"]), (&json!(true), &json!(true)));
        session(&d, "with", cwd, true);
        session(&d, "without", cwd, false);

        let (error, text) = show(&d, "without", "loan.html").await;
        assert!(error && text.contains("道具がありません"), "{text}");
        let (error, text) = show(&d, "with", "/etc/hostname").await;
        assert!(error && text.contains("フォルダーの中"), "{text}");
        assert_eq!(d.reply_htmls.sessions(), Vec::<String>::new());

        let (error, text) = show(&d, "with", "loan.html").await;
        assert!(!error, "{text}");
        let line = text.lines().find(|l| l.starts_with("[html:")).unwrap().to_string();
        let ticket = &line[6..18];
        let say = |session: &str, role: &str| {
            let m = json!({ "type": "transcript.append", "sessionId": session, "entries": [{ "uuid": "u", "ts": "",
                "role": role, "isSidechain": false, "blocks": [{ "type": "text", "text": format!("見てください。\n\n{line}") }] }] });
            d.hub.send(serde_json::from_value(m).unwrap());
        };
        say("with", "assistant");
        let told = last_of(&mut sent, "transcript.append")["entries"][0]["blocks"][0].clone();
        assert_eq!(
            told["html"],
            json!([{ "ticket": ticket, "path": "loan.html", "pages": [{ "id": "p1", "title": "返済" }] }])
        );
        // Neither what the person says, nor another session's reply, has it.
        for (session, role) in [("with", "user"), ("without", "assistant")] {
            say(session, role);
            let told = last_of(&mut sent, "transcript.append")["entries"][0]["blocks"][0].clone();
            assert_eq!(told["html"], Value::Null, "{session} {role}");
        }
        d.reply_htmls.remove("with").await;
        assert_eq!(d.reply_htmls.sessions(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_ticket_of_another_session_is_refused_as_one_that_is_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let cwd = work.path().to_str().unwrap();
        std::fs::write(work.path().join("a.html"), "<p>").unwrap();
        let (d, mut sent) = make(dir.path());
        session(&d, "with", cwd, true);
        session(&d, "other", cwd, true);
        let (_, text) = show(&d, "with", "a.html").await;
        let ticket = text.lines().find(|l| l.starts_with("[html:")).unwrap()[6..18].to_string();
        let mut answers = Vec::new();
        for (view, session, ticket) in [
            ("v1", "other", ticket.as_str()),
            ("v2", "other", "000000000000"),
            ("v3", "nobody", ticket.as_str()),
        ] {
            hub(
                &d,
                json!({ "type": "html.open", "view": view, "sessionId": session, "ticket": ticket, "layout": 1,
                    "place": "card", "width": 700, "height": 400, "scale": 1, "theme": "dark" }),
            );
            let mut answer = Value::Null;
            for _ in 0..500 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                answer = last_of(&mut sent, "html.opened");
                if !answer.is_null() {
                    break;
                }
            }
            assert_eq!(answer["view"], view);
            answers.push((answer["reason"].clone(), answer["error"].clone()));
        }
        assert_eq!(answers[0], answers[1]);
        assert_eq!(
            (&answers[0].0, &answers[2].0),
            (&json!("noTicket"), &json!("noSession"))
        );
        // Nothing runs for them.
        assert!(!dir.path().join("html/chromium").exists());
    }
}
