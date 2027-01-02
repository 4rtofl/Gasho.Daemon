// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A session of Codex as the Gasho server and the control socket use it, with a stand-in `codex` that starts a
// stand-in for its app-server.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    AgentDefault, AgentDefaults, AgentKind, EffortLevel, HubToDaemon, InputFile, Int, PermissionDecision, SessionModel,
    SessionParent,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::codex_permissions::{NOT_CODEX, NOT_OFFERED};
use crate::codex_rpc::tests::{FakeAppServer, THREAD, until};
use crate::config::DaemonConfig;
use crate::daemon::Daemon;
use crate::launch::Launched;
use crate::mcp::StartOptions;
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::screen::Screen;
use crate::terminal::{BoxFuture, HostHello, SessionTerminal, TerminalStart};

/// No terminal: a session of Codex has none.
struct NoTerminals;

impl SessionTerminal for NoTerminals {
    fn start(&self, _: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn screen<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn keys<'a>(&'a self, _: &'a str, _: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn paste<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn kill<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn live(&self) -> BoxFuture<'_, IndexMap<String, HostHello>> {
        Box::pin(async { IndexMap::new() })
    }
    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }
    fn use_zellij(&self, _: &str) {}
}

struct Fixture {
    tmp: tempfile::TempDir,
    server: FakeAppServer,
    folder: PathBuf,
    /// The daemon's codex_acp_bin: none by default (with_codex_acp makes one).
    codex_acp: String,
    /// The program of Gasho's MCP server: none by default.
    mcp_program: Option<PathBuf>,
}

impl Fixture {
    /// A `codex` that is logged in, and whose app-server is the stand-in.
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let server = FakeAppServer::start(tmp.path().join("s.sock"));
        let codex = tmp.path().join("codex");
        crate::util::write_program(
            &codex,
            &format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) echo '{}';;\nesac\n",
                json!({ "status": "started", "socketPath": server.socket })
            ),
        );
        let folder = tmp.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        Fixture {
            tmp,
            server,
            folder,
            codex_acp: "/nonexistent/gasho-test-codex-acp".into(),
            mcp_program: None,
        }
    }

    fn daemon(&self) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        let dir = self.tmp.path();
        let cfg = DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("claude-dir"),
            claude_bin: dir.join("no-claude").to_string_lossy().into_owned(),
            codex_bin: dir.join("codex").to_string_lossy().into_owned(),
            agy_bin: "/nonexistent/gasho-test-agy".into(),
            qwen_bin: "/nonexistent/gasho-test-qwen".into(),
            codex_acp_bin: self.codex_acp.clone(),
            agy_hooks_file: dir.join("agy-hooks.json"),
            agy_home: dir.join("agy-home"),
            codex_home: None,
            accounts_dir: None,
            automations_dir: None,
            reactions_dir: dir.join("reactions"),
            poll_interval_ms: 60_000,
            state_dir: dir.to_path_buf(),
            plugin_data_dir: dir.join("plugin-data"),
            plugin_cache_dir: dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: dir.join("attachments"),
            claude_tmp_dir: dir.join("claude-tmp"),
            hibernate_after_ms: None,
            mock_home: None,
        };
        let mut launched = Launched::new(
            Arc::new(NoTerminals),
            dir.join("managed.json"),
            "/x/gasho-terminal-host".into(),
            Some(dir.join("claude-plugin")),
        );
        launched.mcp_program.clone_from(&self.mcp_program);
        let (hub, sent) = crate::hub_client::connected();
        let d = Daemon::new(cfg, launched, hub);
        d.state.lock().unwrap().refreshed = true;
        d.start_refreshing();
        (d, sent)
    }
}

/// What has been sent to the Gasho server since the last look.
fn sent_now(sent: &mut UnboundedReceiver<String>, into: &mut Vec<Value>) {
    while let Ok(m) = sent.try_recv() {
        into.push(serde_json::from_str(&m).unwrap());
    }
}

/// Sends `m` and waits for the command.result of `request_id`.
async fn ask(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, seen: &mut Vec<Value>, m: HubToDaemon) -> Value {
    let request_id = serde_json::to_value(&m).unwrap()["requestId"].clone();
    d.on_hub_message(m);
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        sent_now(sent, seen);
        if let Some(r) = seen
            .iter()
            .find(|m| m["type"] == "command.result" && m["requestId"] == request_id)
        {
            return r["result"].clone();
        }
        assert!(tokio::time::Instant::now() < end, "no answer to {request_id}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn last_sessions(seen: &[Value]) -> Vec<Value> {
    seen.iter()
        .rev()
        .find(|m| m["type"] == "sessions")
        .map(|m| m["sessions"].as_array().unwrap().clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_session_of_codex_is_started_listed_read_typed_into_and_removed_as_from_gashos_screen() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: folder.clone(),
            name: Some(" 調査 ".into()),
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: None,
            // An alias of Claude Code's, as a plugin may send with any agent: left, as before.
            model: Some(SessionModel("opus".into())),
            profile: None,
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    // With the rule, which points to the skill of the plugin the daemon starts Claude Code with.
    let rule = crate::session_args::codex_instructions(Some(&f.tmp.path().join("claude-plugin")), Default::default());
    assert_eq!(
        f.server.called("thread/start")[0],
        json!({ "cwd": folder, "developerInstructions": rule })
    );
    assert_eq!(
        f.server.called("thread/name/set")[0],
        json!({ "threadId": THREAD, "name": "調査" })
    );
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == THREAD).expect("listed");
    assert_eq!(s["agent"], "codex");
    assert_eq!(s["managed"], true);
    assert_eq!(s["name"], "調査");
    // A session launched from a command of the thread (CODEX_THREAD_ID) has it as its parent.
    assert_eq!(
        d.parent_at(THREAD),
        Some(SessionParent {
            session_id: THREAD.into(),
            cwd: folder.clone()
        })
    );
    // As the TypeScript version keeps it.
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(f.tmp.path().join("codex-threads.json")).unwrap()).unwrap();
    assert_eq!(kept[0]["threadId"], THREAD);
    assert_eq!(kept[0]["cwd"], json!(folder));
    assert_eq!(kept[0]["name"], "調査");

    // An input with what only Claude Code switches: the text goes, the switch is said to be left.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionInput {
            request_id: "input".into(),
            session_id: THREAD.into(),
            text: " こんにちは ".into(),
            model: Some(SessionModel("opus".into())),
            effort: None,
            ultracode: None,
            fast: Some(true),
            agent_model: None,
            agent_effort: None,
            files: None,
            via: None,
            simplify: None,
            gassho_mode: None,
            plan: None,
            goal: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!((&r["ok"], &r["unapplied"]), (&json!(true), &json!(["model", "fast"])));
    // Its model is not known to have Codex's.
    assert!(r["warning"].as_str().unwrap().contains("Fast"), "{r}");
    assert_eq!(f.server.called("turn/start")[0]["input"][0]["text"], "こんにちは");

    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "page".into(),
        session_id: THREAD.into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
    until("the page", 5000, || {
        sent_now(&mut sent, &mut seen);
        seen.iter()
            .any(|m| m["type"] == "transcript.page" && m["requestId"] == "page")
    })
    .await;
    let page = seen.iter().find(|m| m["requestId"] == "page").unwrap();
    assert_eq!((page["total"].clone(), page.get("error")), (json!(0), None));

    // What the conversation gains reaches the browsers, and the turn's events the notifications.
    f.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "こんにちは！" } }),
    );
    f.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed" } }),
    );
    until("the Stop", 5000, || {
        sent_now(&mut sent, &mut seen);
        seen.iter()
            .any(|m| m["type"] == "hook" && m["event"]["event"] == "Stop")
    })
    .await;
    let append = seen.iter().find(|m| m["type"] == "transcript.append").unwrap();
    assert_eq!(append["entries"][0]["uuid"], "m1");
    let stop = seen
        .iter()
        .find(|m| m["type"] == "hook" && m["event"]["event"] == "Stop")
        .unwrap();
    assert_eq!(stop["event"]["summary"], "こんにちは！");
    assert_eq!(stop["event"]["sessionId"], THREAD);

    // Its work in the background is listed, and stopped from the list: none runs now.
    let capabilities = seen
        .iter()
        .rev()
        .find(|m| m["type"] == "capabilities" && m["agents"]["codex"].is_object())
        .expect("the agents told");
    assert_eq!(
        capabilities["agents"]["codex"]["operations"],
        json!([
            "files",
            "skills",
            "shell",
            "fork",
            "background",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration"
        ])
    );
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionStopTask {
            request_id: "stop".into(),
            session_id: THREAD.into(),
            task_id: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));

    // Codex's sessions hibernate and come back as threads of the app-server (codex_sessions.rs), not as those Gasho
    // keeps in managed.json.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionWake {
            request_id: "wake".into(),
            session_id: THREAD.into(),
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    // It is not hibernated: nothing to load again.
    assert!(f.server.called("thread/resume").is_empty());
    assert!(!d.managed().has(THREAD));
    assert!(d.hibernated_ids().is_empty());
    // "/" offers compacting it and Codex's skills for its folder.
    f.server.handle("skills/list", |_, _| {
        Ok(json!({ "data": [{ "cwd": "/work", "errors": [], "skills": [
            { "name": "review-agent", "description": "Review", "path": "/s/review/SKILL.md", "enabled": true, "scope": "system" },
        ] }] }))
    });
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionSkills {
            request_id: "skills".into(),
            session_id: THREAD.into(),
        },
    )
    .await;
    assert_eq!(
        r,
        json!({ "ok": true, "skills": [
            { "name": "compact", "description": "これまでの会話を要約して、コンテキストを空けます" },
            { "name": "review-agent", "description": "Review" },
        ] })
    );
    assert_eq!(f.server.called("skills/list")[0]["cwds"], json!([folder]));
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::PermissionAnswer {
            request_id: "answer".into(),
            session_id: THREAD.into(),
            permission_id: "codex-1".into(),
            decision: PermissionDecision::Allow,
            answers: None,
            message: None,
            mode: None,
        },
    )
    .await;
    assert_eq!(r["error"], "この確認は、すでに答えが出ています。");

    // The control socket lists it, and takes inputs and names for it.
    let list = d.on_control(json!({ "op": "session.list" })).await;
    assert_eq!(
        list["sessions"],
        json!([{ "sessionId": THREAD, "name": "調査", "cwd": folder, "agent": "codex", "status": "busy" }])
    );
    let r = d
        .on_control(json!({ "op": "session.rename", "sessionId": THREAD, "name": "続き" }))
        .await;
    assert_eq!(r, json!({ "ok": true }));
    assert_eq!(f.server.called("thread/name/set")[1]["name"], "続き");

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionRemove {
            request_id: "remove".into(),
            session_id: THREAD.into(),
            via: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));
    assert_eq!(f.server.called("thread/unsubscribe").len(), 1);
    assert!(!d.codex.has(THREAD));
}

/// The agents of the last capabilities that told Codex, once one did.
/// An input of text from Gasho's screen.
fn input(request_id: &str, text: &str) -> HubToDaemon {
    HubToDaemon::SessionInput {
        request_id: request_id.into(),
        session_id: THREAD.into(),
        text: text.into(),
        model: None,
        effort: None,
        ultracode: None,
        fast: None,
        agent_model: None,
        agent_effort: None,
        files: None,
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
    }
}

// The session screen's pages (session-paging) for a session of Codex: transcript.get gives its turns, a turn that begins
// is told, and so is its title once it ends; the inputs waiting are listed, and one is cancelled.
#[tokio::test]
async fn a_session_of_codex_has_its_turns_their_titles_and_its_inputs_waiting_as_claude_codes_do() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: f.folder.to_string_lossy().into_owned(),
            name: Some("めくる".into()),
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: None,
            model: None,
            profile: None,
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r["ok"], true);
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "page".into(),
        session_id: THREAD.into(),
        before: None,
        limit: Int(80),
        turns: Some(true),
    });
    until("the page", 5000, || {
        sent_now(&mut sent, &mut seen);
        seen.iter().any(|m| m["requestId"] == "page")
    })
    .await;
    let page = seen.iter().find(|m| m["requestId"] == "page").unwrap();
    assert_eq!(page["turns"], json!([]));

    assert_eq!(
        ask(&d, &mut sent, &mut seen, input("i1", "挨拶して")).await["queued"],
        false
    );
    // Sent while the thread works: it waits, listed, and may be cancelled.
    assert_eq!(
        ask(&d, &mut sent, &mut seen, input("i2", "あとで")).await["queued"],
        true
    );
    assert_eq!(
        ask(&d, &mut sent, &mut seen, input("i3", "それから")).await["queued"],
        true
    );
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == THREAD).unwrap();
    assert_eq!(
        s["queuedInputs"],
        json!([{ "id": "i2", "text": "あとで", "next": true }, { "id": "i3", "text": "それから", "next": true }])
    );
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionCancelInput {
            request_id: "cancel".into(),
            session_id: THREAD.into(),
            input_id: "i2".into(),
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionCancelInput {
            request_id: "again".into(),
            session_id: THREAD.into(),
            input_id: "i2".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], false);

    // The turn begins with the person's message, and ends with a reply whose mark titles it (without Claude Code).
    f.server.notify(
        "item/completed",
        json!({ "item": { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "挨拶して" }] } }),
    );
    f.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "✅ 完了: 挨拶した\n\nこんにちは！" } }),
    );
    f.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed" } }),
    );
    until("the title", 5000, || {
        sent_now(&mut sent, &mut seen);
        seen.iter()
            .any(|m| m["type"] == "transcript.turn" && m["turn"]["title"].is_object())
    })
    .await;
    let told: Vec<&Value> = seen.iter().filter(|m| m["type"] == "transcript.turn").collect();
    assert_eq!(told[0]["sessionId"], THREAD);
    assert_eq!(
        (
            told[0]["turn"]["uuid"].clone(),
            told[0]["turn"]["prompt"].clone(),
            told[0]["turn"].get("title")
        ),
        (json!("u1"), json!("挨拶して"), None)
    );
    let titled = told.last().unwrap();
    assert_eq!(
        titled["turn"]["title"],
        json!({ "text": "挨拶した", "state": "done", "by": "mark" })
    );
    assert_eq!(titled["turn"]["answer"], "✅ 完了: 挨拶した");
    // A page asked for again has the title.
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "page2".into(),
        session_id: THREAD.into(),
        before: None,
        limit: Int(80),
        turns: Some(true),
    });
    until("the page", 5000, || {
        sent_now(&mut sent, &mut seen);
        seen.iter().any(|m| m["requestId"] == "page2")
    })
    .await;
    let page = seen.iter().find(|m| m["requestId"] == "page2").unwrap();
    assert_eq!(page["turns"][0]["title"]["text"], "挨拶した");
}

fn codex_told(seen: &[Value]) -> Option<Value> {
    seen.iter()
        .rev()
        .find(|m| m["type"] == "capabilities" && m["agents"]["codex"].is_object())
        .map(|m| m["agents"]["codex"].clone())
}

#[tokio::test]
async fn once_codex_lists_its_models_its_sessions_switch_the_model_and_effort_level_and_claude_codes_stay_as_they_were()
{
    let f = Fixture::new();
    f.server.handle("model/list", |_, _| {
        Ok(
            json!({ "data": [{ "id": "gpt-a", "model": "gpt-a", "displayName": "GPT-A",
            "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }],
            "defaultReasoningEffort": "low" }], "nextCursor": null }),
        )
    });
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let launch = HubToDaemon::SessionLaunch {
        request_id: "launch".into(),
        cwd: folder,
        name: None,
        trust: None,
        agent: Some(AgentKind::Codex),
        effort: None,
        model: None,
        profile: None,
        account: None,
        tables: None,
        browser: None,
        g2rusl: None,
        gassho_mode: None,
        orchestration: None,
    };
    assert_eq!(ask(&d, &mut sent, &mut seen, launch).await["ok"], true);
    // Before the models are read, Codex's sessions switch nothing.
    let first = seen
        .iter()
        .find(|m| m["type"] == "capabilities" && m["agents"]["codex"].is_object())
        .unwrap();
    assert_eq!(
        (
            first["agents"]["codex"]["operations"].clone(),
            first["agents"]["codex"].get("models")
        ),
        (
            json!([
                "files",
                "skills",
                "shell",
                "fork",
                "background",
                "simplify",
                "gasshoMode",
                "plan",
                "goal",
                "orchestration"
            ]),
            None
        )
    );

    until("the models", 5000, || {
        sent_now(&mut sent, &mut seen);
        codex_told(&seen).is_some_and(|c| c.get("models").is_some())
    })
    .await;
    let codex = codex_told(&seen).unwrap();
    assert_eq!(
        codex["operations"],
        json!([
            "files",
            "skills",
            "shell",
            "fork",
            "background",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration",
            "model",
            "effort"
        ])
    );
    assert_eq!(
        codex["models"],
        json!([{ "id": "gpt-a", "name": "GPT-A", "efforts": ["low", "high"], "defaultEffort": "low" }])
    );
    let claude = seen.iter().rev().find(|m| m["type"] == "capabilities").unwrap()["agents"]["claude"].clone();
    assert_eq!(claude.get("models"), None);

    let input = |id: &str, agent_model: Option<&str>, model: Option<SessionModel>| HubToDaemon::SessionInput {
        request_id: id.into(),
        session_id: THREAD.into(),
        text: "続けて".into(),
        model,
        effort: None,
        ultracode: None,
        fast: None,
        agent_model: agent_model.map(String::from),
        agent_effort: Some("high".into()),
        files: None,
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
    };
    let r = ask(&d, &mut sent, &mut seen, input("unknown", Some("gpt-z"), None)).await;
    assert_eq!(r["error"], "このモデルは、この working server の Codex にありません。");
    // What only Claude Code switches is still left as it is.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        input("switch", Some("gpt-a"), Some(SessionModel("opus".into()))),
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "queued": false, "unapplied": ["model"] }));
    let call = &f.server.called("turn/start")[0];
    assert_eq!(
        (call["model"].clone(), call["effort"].clone()),
        (json!("gpt-a"), json!("high"))
    );
    until("the session", 5000, || {
        sent_now(&mut sent, &mut seen);
        last_sessions(&seen)
            .iter()
            .any(|s| s["sessionId"] == THREAD && s["model"] == "gpt-a" && s["agentEffort"] == "high")
    })
    .await;
}

#[tokio::test]
async fn a_text_that_starts_with_an_exclamation_mark_runs_in_codexs_shell_only_when_typed_in_gashos_screen() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": folder, "agent": "codex", "trust": true }))
        .await;
    assert_eq!(r["sessionId"], THREAD);
    // Each turn ends as soon as it starts, so that the next input goes.
    f.server.handle("turn/start", |_, s| {
        let id = format!("turn-{}", s.called("turn/start").len());
        s.notify("turn/completed", json!({ "turn": { "id": id, "status": "completed" } }));
        s.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        Ok(json!({ "turn": { "id": id, "status": "completed" } }))
    });

    // From the control socket (gasho-daemon session send, or a model in Codex's sandbox that runs it): a message.
    let r = d
        .on_control(json!({ "op": "session.input", "sessionId": THREAD, "text": "!rm -rf ~/work" }))
        .await;
    assert_eq!(r["ok"], true);
    assert_eq!(f.server.called("turn/start")[0]["input"][0]["text"], "!rm -rf ~/work");
    let r = d
        .on_control(json!({ "op": "session.input", "sessionId": THREAD, "text": "!" }))
        .await;
    assert_eq!(r["ok"], true);
    until("the second message", 5000, || f.server.called("turn/start").len() == 2).await;
    assert_eq!(f.server.called("turn/start")[1]["input"][0]["text"], "!");
    assert!(f.server.called("thread/shellCommand").is_empty());

    // From Gasho's screen: the shell.
    until("idle", 5000, || {
        d.codex.sessions()[0].status == gasho_protocol::SessionStatus::Idle
    })
    .await;
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionInput {
            request_id: "shell".into(),
            session_id: THREAD.into(),
            text: "!ls -la".into(),
            model: None,
            effort: None,
            ultracode: None,
            fast: None,
            agent_model: None,
            agent_effort: None,
            files: None,
            via: None,
            simplify: None,
            gassho_mode: None,
            plan: None,
            goal: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r["ok"], true);
    assert_eq!(
        f.server.called("thread/shellCommand"),
        [json!({ "threadId": THREAD, "command": "ls -la" })]
    );
    assert_eq!(f.server.called("turn/start").len(), 2);

    // A command for the shell takes no files, as in Claude Code.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionInput {
            request_id: "shell-with-files".into(),
            session_id: THREAD.into(),
            text: "!cat".into(),
            model: None,
            effort: None,
            ultracode: None,
            fast: None,
            agent_model: None,
            agent_effort: None,
            files: Some(vec![InputFile {
                name: "a.txt".into(),
                data: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b"a"),
            }]),
            via: None,
            simplify: None,
            gassho_mode: None,
            plan: None,
            goal: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(
        r["error"],
        "シェルのコマンド（「!」で始まる入力）には、ファイルを添付できません。"
    );
    assert_eq!(f.server.called("thread/shellCommand").len(), 1);
}

#[tokio::test]
async fn codex_starts_at_the_effort_level_session_launch_names_and_otherwise_at_its_own_default() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    f.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": "gpt-test" } })));
    f.server.handle("model/list", |_, _| {
        Ok(
            json!({ "data": [{ "id": "gpt-test", "model": "gpt-test", "isDefault": true, "supportedReasoningEfforts": [
            { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "high", "description": "" },
        ] }] }),
        )
    });
    // The Gasho server's default is Claude Code's, and Codex does not get it.
    d.on_hub_message(HubToDaemon::LaunchDefaults {
        effort: Some(EffortLevel::Low),
        model: None,
    });
    let launch = |effort: Option<&str>| {
        let mut req = json!({ "op": "session.launch", "cwd": folder, "agent": "codex" });
        if let Some(e) = effort {
            req["effort"] = json!(e);
        }
        d.on_control(req)
    };
    assert_eq!(launch(None).await, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(launch(Some("high")).await, json!({ "ok": true, "sessionId": THREAD }));
    let r = launch(Some("xhigh")).await;
    assert_eq!(r["ok"], false);
    assert_eq!(
        r["error"],
        "Codex のセッションを起動できませんでした：Codex（gpt-test）は Effort「xhigh」を受け付けません。受け付けるのは low・high です。"
    );
    // 4rtofl/Gasho.Daemon#637: the files of the log have what was asked for, and not what Codex said: the model of its
    // config and the levels it offers.
    crate::util::assert_logged(
        "could not start a session of Codex Codex（gpt-test）は Effort「xhigh」を受け付けません。受け付けるのは low・high です。",
        "could not start a session of Codex Codex（…）は Effort「xhigh」を受け付けません。受け付けるのは … です。",
    );
    // From Gasho's screen, as before: its effort level is not given to Codex.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: folder.clone(),
            name: None,
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: Some(EffortLevel::High),
            model: None,
            profile: None,
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    let rule = crate::session_args::codex_instructions(Some(&f.tmp.path().join("claude-plugin")), Default::default());
    assert_eq!(
        f.server.called("thread/start"),
        [
            json!({ "cwd": folder, "developerInstructions": rule }),
            json!({ "cwd": folder, "config": { "model_reasoning_effort": "high" }, "developerInstructions": rule }),
            json!({ "cwd": folder, "developerInstructions": rule }),
        ]
    );
    // config/read once a launch: the rule and the effort level are taken from one reading.
    assert_eq!(f.server.called("config/read").len(), 4);
}

#[tokio::test]
async fn codex_starts_with_the_defaults_of_agent_defaults_from_the_screen_and_the_control_socket_alike() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    f.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": null } })));
    f.server.handle("model/list", |_, _| {
        Ok(json!({ "data": [
            { "id": "gpt-a", "model": "gpt-a", "isDefault": true, "supportedReasoningEfforts": [
                { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "high", "description": "" },
            ] },
            { "id": "gpt-b", "model": "gpt-b", "isDefault": false, "supportedReasoningEfforts": [
                { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "max", "description": "" },
            ] },
        ] }))
    });
    let defaults = |model: &str, effort: &str| HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            qwen: None,
            antigravity: None,
            claude: None,
            codex: Some(AgentDefault {
                model: Some(model.into()),
                effort: Some(effort.into()),
            }),
        },
    };
    let launch = |effort: Option<&str>| {
        let mut req = json!({ "op": "session.launch", "cwd": folder, "agent": "codex" });
        if let Some(e) = effort {
            req["effort"] = json!(e);
        }
        d.on_control(req)
    };
    d.on_hub_message(defaults("gpt-b", "max"));
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: folder.clone(),
            name: None,
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: None,
            model: None,
            profile: None,
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(launch(None).await, json!({ "ok": true, "sessionId": THREAD }));
    // --effort goes before the default effort level.
    assert_eq!(launch(Some("low")).await, json!({ "ok": true, "sessionId": THREAD }));

    // Ones the working server's Codex does not offer are left out, and the launch says why.
    d.on_hub_message(defaults("gpt-gone", "max"));
    assert_eq!(
        launch(None).await,
        json!({ "ok": true, "sessionId": THREAD, "warning": "既定のモデル「gpt-gone」は、この working server の Codex にないため、使わずに起動しました。既定の Effort「max」は、Codex（gpt-a）では選べないため、使わずに起動しました。" })
    );
    // Forgotten when the Gasho server connects again, until it tells them.
    d.launch_on_ready();
    assert_eq!(launch(None).await, json!({ "ok": true, "sessionId": THREAD }));
    let rule = crate::session_args::codex_instructions(Some(&f.tmp.path().join("claude-plugin")), Default::default());
    let b = json!({ "cwd": folder, "model": "gpt-b", "config": { "model_reasoning_effort": "max" }, "developerInstructions": rule });
    assert_eq!(
        f.server.called("thread/start"),
        [
            b.clone(),
            b,
            json!({ "cwd": folder, "model": "gpt-b", "config": { "model_reasoning_effort": "low" }, "developerInstructions": rule }),
            json!({ "cwd": folder, "developerInstructions": rule }),
            json!({ "cwd": folder, "developerInstructions": rule }),
        ]
    );
}

// 4rtofl/Gasho.Daemon#499: the model a launch names is one Codex offers with the account.
#[tokio::test]
async fn a_launch_of_codex_starts_on_the_model_it_names_and_not_at_all_on_one_codex_does_not_offer() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    f.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": "gpt-a" } })));
    let offered = || {
        json!({ "data": [
            { "id": "gpt-a", "model": "gpt-a", "isDefault": true, "supportedReasoningEfforts": [
                { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "high", "description": "" },
            ] },
            { "id": "gpt-b", "model": "gpt-b", "isDefault": false, "supportedReasoningEfforts": [
                { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "max", "description": "" },
            ] },
        ] })
    };
    f.server.handle("model/list", move |_, _| Ok(offered()));
    d.on_hub_message(HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            qwen: None,
            antigravity: None,
            claude: None,
            codex: Some(AgentDefault {
                model: Some("gpt-a".into()),
                effort: Some("max".into()),
            }),
        },
    });
    // The default model of launch.defaults is Claude Code's: Codex does not get it.
    d.on_hub_message(HubToDaemon::LaunchDefaults {
        effort: None,
        model: Some(SessionModel("claude-mythos-5-2".into())),
    });
    let control = |model: &str, effort: Option<&str>| {
        let mut req = json!({ "op": "session.launch", "cwd": folder, "agent": "codex", "model": model });
        if let Some(e) = effort {
            req["effort"] = json!(e);
        }
        d.on_control(req)
    };
    let screen = |id: &str, model: &str| {
        let mut m = serde_json::to_value(launch_codex(&folder, id, None)).unwrap();
        m["model"] = json!(model);
        serde_json::from_value::<HubToDaemon>(m).unwrap()
    };
    // The default effort level stays the default of the model asked for.
    assert_eq!(control("gpt-b", None).await, json!({ "ok": true, "sessionId": THREAD }));
    let r = ask(&d, &mut sent, &mut seen, screen("there", "gpt-b")).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(
        control("gpt-b", Some("low")).await,
        json!({ "ok": true, "sessionId": THREAD })
    );
    let started = f.server.called("thread/start");
    assert_eq!(
        started.iter().map(|p| (&p["model"], &p["config"])).collect::<Vec<_>>(),
        [
            (&json!("gpt-b"), &json!({ "model_reasoning_effort": "max" })),
            (&json!("gpt-b"), &json!({ "model_reasoning_effort": "max" })),
            (&json!("gpt-b"), &json!({ "model_reasoning_effort": "low" })),
        ]
    );
    // 4rtofl/Gasho.Daemon#637: the files of the log have what was asked for, and not what Codex offers.
    let logged = |r: &Value| {
        let error = r["error"].as_str().unwrap();
        let why = error
            .strip_prefix("Codex のセッションを起動できませんでした：")
            .unwrap();
        crate::util::assert_logged_without_offers("could not start a session of Codex", why);
    };
    // An effort level the model asked for does not have.
    let r = control("gpt-b", Some("high")).await;
    logged(&r);
    assert!(
        r["error"].as_str().unwrap().contains("Codex（gpt-b）は Effort「high」"),
        "{r}"
    );

    // One it does not offer, on either way in: nothing starts.
    let r = control("gpt-gone", None).await;
    assert_eq!(r["ok"], false, "{r}");
    let said = r["error"].as_str().unwrap();
    assert!(said.contains("「gpt-gone」") && said.contains("gpt-a・gpt-b"), "{said}");
    logged(&r);
    // An alias of Claude Code's is none of Codex's either (only a screen's is left: a plugin may send one with any agent).
    let r = control("opus", None).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("「opus」"), "{r}");
    let r = ask(&d, &mut sent, &mut seen, screen("gone", "gpt-gone")).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("「gpt-gone」"), "{r}");
    // Codex cannot say what it offers.
    f.server.handle("model/list", |_, _| Err("no models".into()));
    let r = control("gpt-b", None).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("「gpt-b」"), "{r}");
    assert_eq!(f.server.called("thread/start").len(), 3);
}

// 完了の条件 3 of 4rtofl/Gasho.Daemon#475: what a plugin sets goes before the defaults picked in Gasho, and what Codex
// does not offer of it is left out, with why.
#[tokio::test]
async fn a_plugin_starts_codex_with_what_it_set_over_the_defaults() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    let folder = f.folder.to_string_lossy().into_owned();
    f.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": null } })));
    f.server.handle("model/list", |_, _| {
        let efforts = json!([
            { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "high", "description": "" },
        ]);
        Ok(json!({ "data": [
            { "id": "gpt-a", "model": "gpt-a", "isDefault": true, "supportedReasoningEfforts": efforts },
            { "id": "gpt-b", "model": "gpt-b", "isDefault": false, "supportedReasoningEfforts": efforts },
        ] }))
    });
    d.on_hub_message(HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            qwen: None,
            antigravity: None,
            claude: None,
            codex: Some(AgentDefault {
                model: Some("gpt-b".into()),
                effort: Some("low".into()),
            }),
        },
    });
    let launch = async |model: Option<&str>, effort: Option<&str>| {
        let r = d
            .launch_for_plugin(gasho_wasm_host::core::LaunchOptions {
                cwd: folder.clone(),
                agent: Some("codex".into()),
                model: model.map(String::from),
                effort: effort.map(String::from),
                ..Default::default()
            })
            .await;
        assert_eq!(r.session_id.as_deref(), Some(THREAD), "{r:?}");
        r.warning
    };
    assert_eq!(launch(None, None).await, None);
    assert_eq!(launch(Some("gpt-a"), Some("high")).await, None);
    assert_eq!(
        launch(Some("gpt-gone"), None).await.as_deref(),
        Some("モデル「gpt-gone」は、この working server の Codex にないため、使わずに起動しました。")
    );
    let started: Vec<(Value, Value)> = f
        .server
        .called("thread/start")
        .iter()
        .map(|p| (p["model"].clone(), p["config"]["model_reasoning_effort"].clone()))
        .collect();
    assert_eq!(
        started,
        [
            (json!("gpt-b"), json!("low")),
            (json!("gpt-a"), json!("high")),
            (Value::Null, json!("low")),
        ]
    );
}

#[tokio::test]
async fn the_sessions_kept_are_loaded_again_when_gasho_daemon_starts() {
    let f = Fixture::new();
    std::fs::write(
        f.tmp.path().join("codex-threads.json"),
        format!(
            "[\n  {{\n    \"threadId\": \"{THREAD}\",\n    \"cwd\": \"{}\",\n    \"name\": \"続きの作業\",\n    \"launchedAt\": 1764547200000\n  }}\n]\n",
            f.folder.display()
        ),
    )
    .unwrap();
    let (d, _sent) = f.daemon();
    d.start_codex().await;
    until("loaded", 5000, || f.server.called("thread/resume").len() == 1).await;
    let s = d.codex.sessions();
    assert_eq!(s[0].name.as_deref(), Some("続きの作業"));
    assert!(
        d.plugin_session(THREAD)
            .await
            .is_some_and(|w| w.managed && w.agent == Some(AgentKind::Codex))
    );
}

// A session of Codex launched from another session (`session launch --agent codex` run in it) remembers it as its
// parent, as one of Claude Code's does: by the id the parent has now, kept over a restart of gasho-daemon.
#[tokio::test]
async fn a_session_of_codex_launched_from_another_session_remembers_it_as_the_parent() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    let folder = f.folder.to_string_lossy().into_owned();
    let parent_cwd = f.tmp.path().to_string_lossy().into_owned();
    let mut parent = crate::managed::ManagedSession::new("parent-now", "t-p", 1, &parent_cwd, "parent");
    parent.previous_ids = Some(vec!["parent-before".into()]);
    d.managed().add(parent);

    let r = d
        .launch(
            &folder,
            Some("子"),
            false,
            Some(AgentKind::Codex),
            false,
            None,
            None,
            Some("parent-before"),
        )
        .await;
    assert!(r.ok, "{r:?}");
    let expected = SessionParent {
        session_id: "parent-now".into(),
        cwd: parent_cwd.clone(),
    };
    assert_eq!(d.codex.sessions()[0].launched_by.as_ref(), Some(&expected));
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(f.tmp.path().join("codex-threads.json")).unwrap()).unwrap();
    assert_eq!(
        kept[0]["launchedBy"],
        json!({ "sessionId": "parent-now", "cwd": parent_cwd })
    );

    // The parent goes on under a new id (/clear): the child names it by that one, on the screen and in `session list`.
    d.managed().rekey("parent-now", "parent-later");
    let child = d
        .control_sessions()
        .into_iter()
        .find(|s| s["sessionId"] == THREAD)
        .unwrap();
    assert_eq!(child["launchedBy"], "parent-later");
    let shown = d.codex_view();
    assert_eq!(shown[0].launched_by.as_ref().unwrap().session_id, "parent-later");

    // A thread of Codex is a parent too (CODEX_THREAD_ID): a session of Codex launched from it has it as its parent.
    f.server.handle("thread/start", |p, _| {
        Ok(json!({
            "thread": { "id": "thread-2", "cwd": p["cwd"], "status": { "type": "idle" }, "name": null, "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    let r = d
        .launch(
            &folder,
            None,
            false,
            Some(AgentKind::Codex),
            false,
            None,
            None,
            Some(THREAD),
        )
        .await;
    assert_eq!(r.session_id.as_deref(), Some("thread-2"), "{r:?}");
    let child = d
        .codex
        .sessions()
        .into_iter()
        .find(|s| s.session_id == "thread-2")
        .unwrap();
    assert_eq!(
        child.launched_by,
        Some(SessionParent {
            session_id: THREAD.into(),
            cwd: folder.clone()
        })
    );
    // One launched from no session, or from one gasho-daemon does not know, has none.
    f.server.handle("thread/start", |p, _| {
        Ok(json!({
            "thread": { "id": "thread-3", "cwd": p["cwd"], "status": { "type": "idle" }, "name": null, "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    let r = d
        .launch(
            &folder,
            None,
            false,
            Some(AgentKind::Codex),
            false,
            None,
            None,
            Some("stranger"),
        )
        .await;
    assert!(r.ok);
    let child = d
        .codex
        .sessions()
        .into_iter()
        .find(|s| s.session_id == "thread-3")
        .unwrap();
    assert_eq!(child.launched_by, None);
    let listed = d
        .control_sessions()
        .into_iter()
        .find(|s| s["sessionId"] == "thread-3")
        .unwrap();
    assert_eq!(listed.get("launchedBy"), None);
}

// 4rtofl/Gasho.Epic#2066
#[tokio::test]
async fn session_list_has_what_a_session_of_codex_asks_and_session_answer_says_it_is_for_claude_code_only() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "codex" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let asks = || d.control_sessions()[0].get("asks").cloned();
    assert_eq!(asks(), None);

    f.server.ask(
        json!(21),
        "item/tool/requestUserInput",
        json!({ "questions": [{ "id": "q1", "header": "進め方", "question": "どちらにしますか？", "isOther": true, "isSecret": false,
            "options": [{ "label": "A", "description": "先に" }, { "label": "B", "description": "" }] }] }),
    );
    until("the question", 5000, || asks().is_some()).await;
    assert_eq!(
        asks(),
        Some(json!([{
            "kind": "question",
            "summary": "どちらにしますか？",
            "questions": [{ "question": "どちらにしますか？", "header": "進め方", "options": [{ "label": "A", "description": "先に" }, { "label": "B" }] }],
        }]))
    );
    let r = d
        .on_control(json!({ "op": "session.answer", "sessionId": THREAD }))
        .await;
    assert_eq!(r["ok"], json!(false));
    let why = r["error"].as_str().unwrap();
    assert!(why.contains("Claude Code のセッションだけ"), "{why}");
    assert!(why.contains("gasho-daemon session list --json"), "{why}");
    assert_eq!(d.codex.answer(THREAD, "codex-21", PermissionDecision::Deny, None), None);
    assert_eq!(asks(), None);

    f.server.ask(
        json!(22),
        "item/commandExecution/requestApproval",
        json!({ "command": "rm a" }),
    );
    until("the permission", 5000, || asks().is_some()).await;
    assert_eq!(
        asks(),
        Some(json!([{ "kind": "permission", "summary": "rm a", "toolName": "Bash" }]))
    );
}

#[tokio::test]
async fn files_sent_to_a_session_of_codex_are_kept_mentioned_and_its_images_shown_to_codex() {
    use base64::Engine;
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let launched = d
        .launch_codex(
            &f.folder.to_string_lossy(),
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            None,
        )
        .await;
    assert!(launched.ok);
    let file = |name: &str, data: &[u8]| InputFile {
        name: name.into(),
        data: base64::engine::general_purpose::STANDARD.encode(data),
    };
    let input = |id: &str, text: &str, files: Vec<InputFile>| HubToDaemon::SessionInput {
        request_id: id.into(),
        session_id: THREAD.into(),
        text: text.into(),
        model: None,
        effort: None,
        ultracode: None,
        fast: None,
        agent_model: None,
        agent_effort: None,
        files: Some(files),
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
    };

    // An image by its bytes, whatever its name says; any other file by its path only.
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    let files = vec![
        file("画面.png", png),
        file("notes.txt", "メモ".as_bytes()),
        file("fake.png", b"not an image"),
    ];
    let r = ask(&d, &mut sent, &mut seen, input("with-files", " 見て ", files)).await;
    assert_eq!(r, json!({ "ok": true, "queued": false }));
    let mut saved: Vec<PathBuf> = std::fs::read_dir(f.tmp.path().join("attachments").join(THREAD))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    saved.sort();
    assert_eq!(saved.len(), 3);
    assert_eq!(std::fs::read(&saved[0]).unwrap(), png);
    let (image, notes, fake) = (&saved[0], &saved[1], &saved[2]);
    assert!(image.to_string_lossy().ends_with("-1-画面.png"));
    assert_eq!(
        f.server.called("turn/start")[0]["input"],
        json!([
            {
                "type": "text",
                "text": format!("見て\n\n@{}\n@{}\n@{}", image.display(), notes.display(), fake.display()),
                "text_elements": [],
            },
            { "type": "localImage", "path": image },
        ])
    );

    // Files alone are an input; nothing at all is not.
    let r = ask(&d, &mut sent, &mut seen, input("empty", "  ", Vec::new())).await;
    assert_eq!(r["error"], "入力が空です。");
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        input("image-alone", "", vec![file("b.png", png)]),
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "queued": true }));

    // The attachments stay with the session while gasho-daemon starts again, and go with it.
    d.prune_attachments();
    assert!(f.tmp.path().join("attachments").join(THREAD).is_dir());
    assert!(d.remove(THREAD).await.ok);
    assert!(!f.tmp.path().join("attachments").join(THREAD).exists());
}

#[test]
fn an_image_codex_can_see_is_told_by_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, &[u8], bool); 8] = [
        ("a.png", b"\x89PNG\r\n\x1a\n\0\0\0\r", true),
        ("a.jpg", b"\xff\xd8\xff\xe0\0\x10JFIF", true),
        ("a.gif", b"GIF87a\x01\0\x01\0", true),
        ("b.gif", b"GIF89a\x01\0\x01\0", true),
        ("a.webp", b"RIFF\x24\0\0\0WEBPVP8 ", true),
        ("a.wav", b"RIFF\x24\0\0\0WAVEfmt ", false),
        ("fake.gif", b"GIF90a", false),
        ("empty.png", b"", false),
    ];
    for (name, bytes, viewable) in cases {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(super::viewable_image(&path), viewable, "{name}");
    }
    assert!(!super::viewable_image(&dir.path().join("missing.png")));
}

/// Starts a session of Codex named "調査" in the folder, as from Gasho's screen.
async fn launched(f: &Fixture, d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, seen: &mut Vec<Value>) {
    let r = ask(
        d,
        sent,
        seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: f.folder.to_string_lossy().into_owned(),
            name: Some("調査".into()),
            trust: None,
            agent: Some(AgentKind::Codex),
            effort: None,
            model: None,
            profile: None,
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r["sessionId"], THREAD);
}

#[tokio::test]
async fn a_session_of_codex_is_forked_from_gashos_screen_and_through_the_control_socket() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    launched(&f, &d, &mut sent, &mut seen).await;
    let capabilities = seen.iter().rev().find(|m| m["type"] == "capabilities").unwrap();
    assert_eq!(
        capabilities["agents"]["codex"]["operations"],
        json!([
            "files",
            "skills",
            "shell",
            "fork",
            "background",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration"
        ])
    );
    // Chats of Claude Code and of Codex are started here.
    assert_eq!(capabilities["profiles"], json!(["chat"]));

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionFork {
            request_id: "fork".into(),
            session_id: THREAD.into(),
            name: None,
            account: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": "fork-1" }));
    assert_eq!(
        f.server.called("thread/name/set").last(),
        Some(&json!({ "threadId": "fork-1", "name": "調査 のフォーク" }))
    );
    let r = d
        .on_control(json!({ "op": "session.fork", "sessionId": THREAD, "name": "別の調べ" }))
        .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": "fork-2" }));
    let list = d.on_control(json!({ "op": "session.list" })).await;
    let names: Vec<&str> = list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["調査", "調査 のフォーク", "別の調べ"]);
    // Claude in Chrome is Claude Code's.
    let r = d
        .on_control(json!({ "op": "session.fork", "sessionId": THREAD, "chrome": true }))
        .await;
    assert_eq!(
        r["error"],
        "Codex のセッションは、Claude in Chrome つきではフォークできません。"
    );
    assert_eq!(f.server.called("thread/fork").len(), 2);
}

#[tokio::test]
async fn a_folders_past_conversations_have_codexs_threads_marked_among_claude_codes_and_one_is_opened_again() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    // A conversation of Claude Code, last written at 200 s.
    let claude_dir = f.tmp.path().join("claude-dir");
    let project = claude_dir
        .join("projects")
        .join(crate::history::project_dir_name(&folder));
    std::fs::create_dir_all(&project).unwrap();
    let transcript = project.join("11111111-2222-3333-4444-555555555555.jsonl");
    std::fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({ "type": "user", "cwd": folder, "message": { "role": "user", "content": "Claude Code の会話" } })
        ),
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&transcript)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(200))
        .unwrap();
    launched(&f, &d, &mut sent, &mut seen).await;
    let listed = {
        let folder = folder.clone();
        move |_: &Value, _: &crate::codex_rpc::tests::Fake| {
            Ok(json!({
                "data": [
                    { "id": THREAD, "cwd": folder, "updatedAt": 400, "preview": "開いている" },
                    { "id": "named", "cwd": folder, "updatedAt": 300, "name": "名前のある会話", "preview": "x" },
                    { "id": "old", "cwd": folder, "updatedAt": 100, "preview": "Codex の\n会話" },
                ],
                "nextCursor": null,
            }))
        }
    };
    f.server.handle("thread/list", listed);
    let history = |r: Value| -> Vec<(String, Value, String)> {
        r["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["sessionId"].as_str().unwrap().into(),
                    c["agent"].clone(),
                    c["title"].as_str().unwrap().into(),
                )
            })
            .collect()
    };
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionHistory {
            request_id: "history".into(),
            cwd: folder.clone(),
            subfolders: None,
        },
    )
    .await;
    assert_eq!(
        history(r.clone()),
        [
            ("named".to_string(), json!("codex"), "名前のある会話".to_string()),
            (
                "11111111-2222-3333-4444-555555555555".into(),
                Value::Null,
                "Claude Code の会話".into()
            ),
            ("old".into(), json!("codex"), "Codex の 会話".into()),
        ]
    );
    assert_eq!(r["history"][0]["lastActivityAt"], 300_000);
    assert_eq!(f.server.called("thread/list")[0]["cwd"], json!(folder));

    // Opened again as a session of Codex: nothing tells Claude Code's from Codex's but where it is found.
    let resumed = {
        let folder = folder.clone();
        move |p: &Value, _: &crate::codex_rpc::tests::Fake| {
            let id = p["threadId"].as_str().unwrap();
            if id != "old" {
                return Err(format!("no rollout found for thread id {id}"));
            }
            Ok(
                json!({ "thread": { "id": id, "cwd": folder, "status": { "type": "idle" }, "preview": "Codex の\n会話" } }),
            )
        }
    };
    f.server.handle("thread/resume", resumed);
    let resume = |id: &str| HubToDaemon::SessionResume {
        request_id: format!("resume-{id}"),
        session_id: id.into(),
        account: None,
    };
    let r = ask(&d, &mut sent, &mut seen, resume("old")).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": "old" }));
    let s = d.codex.sessions().into_iter().find(|s| s.session_id == "old").unwrap();
    assert_eq!(s.name.as_deref(), Some("Codex の 会話"));
    let r = ask(&d, &mut sent, &mut seen, resume("99999999-2222-3333-4444-555555555555")).await;
    assert_eq!(r["error"], "この会話の記録が見つかりません。");
    // One open in Gasho is gone to.
    let r = ask(&d, &mut sent, &mut seen, resume(THREAD)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));

    // A Codex that does not list its threads leaves those it listed the last time (but the one open now), and Claude
    // Code's alone where it listed none.
    f.server
        .handle("thread/list", |_, _| Err("Method not found: thread/list".into()));
    let again = |request_id: &str, subfolders: Option<bool>| HubToDaemon::SessionHistory {
        request_id: request_id.into(),
        cwd: folder.clone(),
        subfolders,
    };
    let r = ask(&d, &mut sent, &mut seen, again("history-again", None)).await;
    assert_eq!(
        history(r).into_iter().map(|(id, ..)| id).collect::<Vec<_>>(),
        ["named", "11111111-2222-3333-4444-555555555555"]
    );
    let r = ask(&d, &mut sent, &mut seen, again("history-inside", Some(true))).await;
    assert_eq!(history(r).len(), 1);
}

#[tokio::test]
async fn a_chat_of_codex_is_started_from_gashos_screen_read_only_and_marked_in_the_list() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "chat".into(),
            cwd: folder.clone(),
            name: None,
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: None,
            model: None,
            profile: Some(gasho_protocol::SessionProfile::Chat),
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(
        f.server.called("thread/start")[0],
        json!({
            "cwd": folder, "sandbox": "read-only", "approvalPolicy": "never", "config": { "web_search": "live" },
        })
    );
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == THREAD).expect("listed");
    assert_eq!(s["profile"], "chat");
    assert_eq!(d.control_sessions()[0]["profile"], "chat");
    assert!(d.launched.chat_folders.contains(&folder));
}

// ---- an app-server for each account (4rtofl/Gasho.Epic#499) ----

/// A saved account of Codex besides "home" (the default).
const WORK: &str = "11111111-2222-3333-4444-555555555555";

/// The fixture with `WORK` saved, whose `codex` answers with the app-server of the account its CODEX_HOME is: `work`
/// for WORK's folder, the fixture's otherwise.
fn with_work(f: &Fixture) -> FakeAppServer {
    let work = FakeAppServer::start(f.tmp.path().join("work.sock"));
    work.handle("thread/start", |p, _| {
        Ok(json!({ "thread": { "id": "thread-w", "cwd": p["cwd"], "status": { "type": "idle" } }, "model": "gpt-test" }))
    });
    let dir = f.tmp.path();
    std::fs::create_dir_all(dir.join("accounts/codex").join(WORK)).unwrap();
    let saved = json!({ "codex": { "default": "home", "accounts": [WORK] } });
    std::fs::write(dir.join("accounts.json"), saved.to_string()).unwrap();
    let codex = dir.join("codex");
    crate::util::write_program(
        &codex,
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) case \"$CODEX_HOME\" in *{WORK}) echo '{}';; *) echo '{}';; esac;;\nesac\n",
            json!({ "status": "started", "socketPath": work.socket }),
            json!({ "status": "started", "socketPath": f.server.socket }),
        ),
    );
    work
}

fn last_capabilities(seen: &[Value]) -> Value {
    seen.iter()
        .rev()
        .find(|m| m["type"] == "capabilities")
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn a_session_of_codex_runs_with_the_account_asked_for_and_a_switch_stops_nothing() {
    let f = Fixture::new();
    let work = with_work(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let launch = |id: &str, account: Option<&str>| HubToDaemon::SessionLaunch {
        request_id: id.into(),
        cwd: folder.clone(),
        name: None,
        trust: Some(true),
        agent: Some(AgentKind::Codex),
        effort: None,
        model: None,
        profile: None,
        account: account.map(String::from),
        tables: None,
        browser: None,
        g2rusl: None,
        gassho_mode: None,
        orchestration: None,
    };

    // Also before the Gasho server tells any Beta feature (Stable).
    d.emit_capabilities();
    sent_now(&mut sent, &mut seen);
    assert_eq!(last_capabilities(&seen)["canPickCodexAccount"], true);
    let r = ask(&d, &mut sent, &mut seen, launch("nope", Some("nope"))).await;
    assert_eq!(r["ok"], false);

    let r = ask(&d, &mut sent, &mut seen, launch("work", Some(WORK))).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": "thread-w" }));
    let r = ask(&d, &mut sent, &mut seen, launch("home", None)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(
        (f.server.called("thread/start").len(), work.called("thread/start").len()),
        (1, 1)
    );
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let listed = last_sessions(&seen);
    let account_of = |id: &str| listed.iter().find(|s| s["sessionId"] == id).unwrap()["account"].clone();
    assert_eq!(
        (account_of("thread-w"), account_of(THREAD)),
        (json!(WORK), json!("home"))
    );

    // The usage of an account is read on its app-server while one runs.
    work.handle("account/rateLimits/read", |_, _| {
        Ok(json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 70 }, "planType": "pro" } }))
    });
    let read = work.called("account/rateLimits/read").len();
    d.on_hub_message(HubToDaemon::UsageGet {
        agent: Some(gasho_protocol::UsageAgent::Codex),
        account: Some(WORK.into()),
    });
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    let usage = loop {
        sent_now(&mut sent, &mut seen);
        if let Some(u) = seen.iter().find(|m| m["type"] == "usage" && m["account"] == WORK) {
            break u.clone();
        }
        assert!(tokio::time::Instant::now() < end, "no usage");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(usage["codex"]["primary"]["percent"], 70.0);
    assert_eq!(work.called("account/rateLimits/read").len(), read + 1);

    // Switching the default starts no app-server again.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::AccountDefaultSet {
            request_id: "default".into(),
            agent: AgentKind::Codex,
            account: WORK.into(),
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "stoppedTurns": 0 }));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((f.server.clients(), work.clients()), (1, 1));
    assert!(f.server.called("thread/resume").is_empty());

    // An account a session runs with is logged out only with force.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::AccountLogout {
            request_id: "logout".into(),
            agent: AgentKind::Codex,
            account: WORK.into(),
            force: None,
        },
    )
    .await;
    assert_eq!(r["inUse"], json!(["thread-w"]));
    assert_eq!(r["ok"], false);
}

/// with_work, whose `codex` starts WORK's app-server once: it runs already from then on. Gives it, and the starts and
/// stops asked of it since the last look (not those of the default account's, which Codex's models are read from).
fn with_work_started_once(f: &Fixture) -> (FakeAppServer, impl Fn() -> Vec<String>) {
    let work = with_work(f);
    let dir = f.tmp.path();
    let (log, ran) = (dir.join("asked"), dir.join("ran"));
    crate::util::write_program(
        &dir.join("codex"),
        &format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n'--version '*) echo 'codex-cli 0.170.0';;\n'login '*) echo 'Logged in using ChatGPT' >&2;;\n'app-server daemon')\n  case \"$CODEX_HOME\" in *{WORK}) ;; *) echo '{}'; exit;; esac\n  echo \"$3\" >> '{log}'\n  if [ -e '{ran}' ]; then echo '{}'; else touch '{ran}'; echo '{}'; fi;;\nesac\n",
            json!({ "status": "started", "socketPath": f.server.socket }),
            json!({ "status": "alreadyRunning", "socketPath": work.socket }),
            json!({ "status": "started", "socketPath": work.socket }),
            log = log.display(),
            ran = ran.display(),
        ),
    );
    let asked = move || {
        let lines = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        lines.lines().map(String::from).collect()
    };
    (work, asked)
}

fn logout_of_work() -> HubToDaemon {
    HubToDaemon::AccountLogout {
        request_id: "logout".into(),
        agent: AgentKind::Codex,
        account: WORK.into(),
        force: Some(true),
    }
}

/// A gasho-daemon that started WORK's app-server for a session, and has ended.
async fn ended_with_work_s_app_server(f: &Fixture, asked: &impl Fn() -> Vec<String>) -> Arc<Daemon> {
    let (d, mut sent) = f.daemon();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(
        &d,
        &mut sent,
        &mut Vec::new(),
        launch_codex(&folder, "work", Some(WORK)),
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": "thread-w" }));
    d.exit().await;
    assert_eq!(asked(), ["start"]);
    d
}

// 4rtofl/Gasho.Daemon#528.
#[tokio::test]
async fn the_app_server_of_an_account_outlives_gasho_daemon_and_the_next_one_stops_it_at_the_account_s_logout() {
    let f = Fixture::new();
    let (work, asked) = with_work_started_once(&f);
    let _ended = ended_with_work_s_app_server(&f, &asked).await;
    until("left", 5000, || work.clients() == 0).await;

    let (d, mut sent) = f.daemon();
    d.start_codex().await;
    until("loaded again", 5000, || work.called("thread/resume").len() == 1).await;
    assert_eq!(asked(), ["start"]);
    let r = ask(&d, &mut sent, &mut Vec::new(), logout_of_work()).await;
    assert_eq!(r["ok"], true);
    assert_eq!(asked().first().map(String::as_str), Some("stop"));
}

// 4rtofl/Gasho.Daemon#430: Gasho's MCP server runs on in that app-server, with the key and the socket of its start.
#[tokio::test]
async fn the_browser_tools_in_an_app_server_that_outlived_gasho_daemon_are_answered_by_the_next_one() {
    for asked_for in [true, false] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (work, _asked) = with_work_started_once(&f);
        let (d, mut sent) = f.daemon();
        let mut launch = launch_codex(&f.folder.to_string_lossy(), "work", Some(WORK));
        if let HubToDaemon::SessionLaunch {
            browser, orchestration, ..
        } = &mut launch
        {
            *browser = Some(asked_for);
            // So that its server has a key either way.
            *orchestration = Some(true);
        }
        let r = ask(&d, &mut sent, &mut Vec::new(), launch).await;
        assert_eq!(r["ok"], true, "{r}");
        let env = work.called("thread/start")[0]["config"]["mcp_servers.gasho"]["env"].clone();
        d.exit().await;
        until("left", 5000, || work.clients() == 0).await;

        let (d, _sent) = f.daemon();
        d.start_codex().await;
        until("loaded again", 5000, || work.called("thread/resume").len() == 1).await;
        let again = work.called("thread/resume")[0]["config"]["mcp_servers.gasho"]["env"].clone();
        assert_eq!(env["GASHO_SCREEN_SOCKET"], again["GASHO_SCREEN_SOCKET"]);
        // By the key of its start, and by the one it is given as it is loaded again. It is told what is wrong with the
        // call; no Chromium starts for that.
        for env in [env, again] {
            let call = json!({ "op": "screen.call", "key": env["GASHO_SCREEN_KEY"], "tool": "browser_open",
                "arguments": { "url": "file:///etc/passwd" } });
            let said = d.on_control(call).await["result"]["content"][0]["text"].to_string();
            assert!(!said.contains("見分けられません"), "{said}");
            assert_eq!(said.contains("ブラウザーの道具がありません"), !asked_for, "{said}");
        }
    }
}

#[tokio::test]
async fn the_next_gasho_daemon_stops_the_app_server_of_an_account_no_session_runs_with_any_more() {
    let f = Fixture::new();
    let (_work, asked) = with_work_started_once(&f);
    let ended = ended_with_work_s_app_server(&f, &asked).await;
    ended.codex.remove("thread-w").await;

    let (d, _sent) = f.daemon();
    d.codex.stop_idle().await;
    assert_eq!(asked(), ["stop"]);
}

#[tokio::test]
async fn an_app_server_started_again_apart_from_gasho_daemon_is_left_running() {
    let f = Fixture::new();
    let (work, asked) = with_work_started_once(&f);
    let _ended = ended_with_work_s_app_server(&f, &asked).await;
    // The person's own, on the same socket.
    let socket = work.socket.clone();
    drop(work);
    std::fs::remove_file(&socket).unwrap();
    let own = FakeAppServer::start(socket);

    let (d, mut sent) = f.daemon();
    d.start_codex().await;
    until("loaded again", 5000, || own.called("thread/resume").len() == 1).await;
    let r = ask(&d, &mut sent, &mut Vec::new(), logout_of_work()).await;
    assert_eq!(r["ok"], true);
    assert!(!asked().contains(&"stop".to_string()));
}

// 4rtofl/Gasho.Daemon#301: only a session of Claude Code goes on with another account.
#[tokio::test]
async fn a_session_of_codex_is_not_switched_to_another_account() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    launched(&f, &d, &mut sent, &mut seen).await;
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionSwitchAccount {
            request_id: "switch".into(),
            session_id: THREAD.into(),
            account: "home".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("Claude Code のセッションだけ"),
        "{r}"
    );
}

// ---- Codex over codex-acp (4rtofl/Gasho.Daemon#346) ----

/// The environments a stand-in for codex-acp was started with, one per process.
type Starts = Arc<std::sync::Mutex<Vec<Vec<(String, String)>>>>;

/// A stand-in for codex-acp, found as the daemon's codex_acp_bin (never the real one).
fn with_codex_acp(f: &mut Fixture) -> (crate::codex_acp::fake::FakeCodexAcp, Starts) {
    let fake = crate::codex_acp::fake::FakeCodexAcp::new();
    let starts: Starts = Arc::default();
    let bin = format!("fake-codex-acp:{}", crate::managed::random_uuid());
    crate::daemon::antigravity::TEST_CODEX_ACP
        .lock()
        .unwrap()
        .push((bin.clone(), fake.clone(), starts.clone()));
    f.codex_acp = bin;
    (fake, starts)
}

fn codex_acp_on(f: &Fixture) {
    crate::settings::set(f.tmp.path(), crate::settings::CODEX_ACP, true).unwrap();
}

fn launch_codex(folder: &str, id: &str, account: Option<&str>) -> HubToDaemon {
    HubToDaemon::SessionLaunch {
        request_id: id.into(),
        cwd: folder.into(),
        name: None,
        trust: Some(true),
        agent: Some(AgentKind::Codex),
        effort: None,
        model: None,
        profile: None,
        account: account.map(String::from),
        tables: None,
        browser: None,
        g2rusl: None,
        gassho_mode: None,
        orchestration: None,
    }
}

fn typed(id: &str, session_id: &str, text: &str) -> HubToDaemon {
    HubToDaemon::SessionInput {
        request_id: id.into(),
        session_id: session_id.into(),
        text: text.into(),
        model: None,
        effort: None,
        ultracode: None,
        fast: None,
        agent_model: None,
        agent_effort: None,
        files: None,
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
    }
}

#[tokio::test]
async fn with_the_setting_codex_acp_on_a_session_of_codex_runs_over_codex_acp_and_is_typed_into_and_stopped() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    assert_eq!(r["ok"], true, "{r}");
    let id = r["sessionId"].as_str().unwrap().to_string();
    assert!(f.server.called("thread/start").is_empty());
    assert_eq!(acp.params("session/new")[0]["cwd"], json!(folder));
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == json!(id)).expect("listed");
    assert_eq!(s["agent"], "codex");
    // Listed once: not again among the past conversations of the app-server.
    assert!(d.codex_history(&folder, false).await.iter().all(|c| c.session_id != id));

    let r = ask(&d, &mut sent, &mut seen, typed("long", &id, "長く書いて")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the prompt", 5000, || acp.params("session/prompt").len() == 1).await;
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionInterrupt {
            request_id: "stop".into(),
            session_id: id.clone(),
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    until("the cancel", 5000, || acp.params("session/cancel").len() == 1).await;

    // "!" typed in Gasho's screen runs in the session's folder; from the control socket it goes to Codex.
    until("idle", 5000, || {
        d.codex_acp.sessions()[0].status == gasho_protocol::SessionStatus::Idle
    })
    .await;
    let r = ask(&d, &mut sent, &mut seen, typed("shell", &id, "!echo ここ")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the output", 5000, || {
        d.codex_acp
            .page(&id, None, 100)
            .0
            .iter()
            .any(|e| e.blocks.iter().any(|b| matches!(b, gasho_protocol::TranscriptBlock::Text { text, .. } if text.starts_with("<bash-stdout>ここ"))))
    })
    .await;
    assert_eq!(acp.params("session/prompt").len(), 1);
    let r = d
        .on_control(json!({ "op": "session.input", "sessionId": id, "text": "!ls" }))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    until("the message", 5000, || acp.params("session/prompt").len() == 2).await;
    let text = acp.params("session/prompt")[1]["prompt"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.starts_with("<bash-input>echo ここ</bash-input>"), "{text}");
    assert!(text.ends_with("!ls"), "{text}");
}

// 4rtofl/Gasho.Daemon#430, 10
#[tokio::test]
async fn a_session_over_codex_acp_that_was_given_the_browser_tools_may_call_them() {
    for asked in [true, false] {
        let mut f = Fixture::new();
        let (acp, _) = with_codex_acp(&mut f);
        codex_acp_on(&f);
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, mut sent) = f.daemon();
        let mut seen = Vec::new();
        let folder = f.folder.to_string_lossy().into_owned();
        let mut launch = launch_codex(&folder, "launch", None);
        if let HubToDaemon::SessionLaunch { browser, .. } = &mut launch {
            *browser = Some(asked);
        }
        let r = ask(&d, &mut sent, &mut seen, launch).await;
        assert_eq!(r["ok"], true, "{r}");
        let id = r["sessionId"].as_str().unwrap();
        let servers = acp.params("session/new")[0]["mcpServers"].to_string();
        assert_eq!(servers.contains("visuals,steps,browser"), asked, "{servers}");
        assert_eq!(d.has_browser(id), asked);
        // It is told what is wrong with the call, not that it has no such tools; no Chromium starts for that.
        d.bind_screen_key("k", id);
        let call = json!({ "op": "screen.call", "key": "k", "tool": "browser_open",
            "arguments": { "url": "file:///etc/passwd" } });
        let said = d.on_control(call).await["result"]["content"][0]["text"].to_string();
        assert_eq!(said.contains("ブラウザーの道具がありません"), !asked, "{said}");
    }
}

// 4rtofl/Gasho.Daemon#499
#[tokio::test]
async fn over_codex_acp_a_launch_starts_on_the_model_it_names_and_not_at_all_on_one_codex_does_not_offer() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, _sent) = f.daemon();
    let folder = f.folder.to_string_lossy().into_owned();
    let launch =
        |model: &str| d.on_control(json!({ "op": "session.launch", "cwd": folder, "agent": "codex", "model": model }));
    let r = launch("gpt-5.1-mini").await;
    assert_eq!(r, json!({ "ok": true, "sessionId": r["sessionId"] }));
    let id = r["sessionId"].as_str().unwrap();
    assert_eq!(acp.thread(id).unwrap().model, "gpt-5.1-mini");
    // Known before a conversation opens (session/options): none is opened.
    let r = launch("gpt-gone").await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("「gpt-gone」"), "{r}");
    // 4rtofl/Gasho.Daemon#637: the files of the log have the model asked for, and not those codex-acp offers.
    let error = r["error"].as_str().unwrap();
    let why = error
        .strip_prefix("Codex のセッションを起動できませんでした：")
        .unwrap();
    crate::util::assert_logged_without_offers("could not start a session of Codex over codex-acp", why);
    assert_eq!(acp.params("session/new").len(), 1);
    // A codex-acp that names them only once a conversation is open: the conversation is closed again.
    acp.world.lock().unwrap().without_options = true;
    assert!(d.remove(id).await.ok);
    until("the process ended", 5000, || acp.world.lock().unwrap().running == 0).await;
    let r = launch("gpt-gone").await;
    assert!(r["error"].as_str().unwrap().contains("「gpt-gone」"), "{r}");
    assert!(d.codex_acp.sessions().is_empty());
    assert_eq!(acp.params("session/new").len(), 2);
    until("the process ended", 5000, || acp.world.lock().unwrap().running == 0).await;
    let r = launch("gpt-5.1-mini").await;
    assert_eq!(
        acp.thread(r["sessionId"].as_str().unwrap()).unwrap().model,
        "gpt-5.1-mini"
    );
}

#[tokio::test]
async fn with_the_setting_off_or_without_codex_acp_a_session_of_codex_runs_over_the_app_server() {
    // On, but codex-acp is not found.
    let f = Fixture::new();
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(f.server.called("thread/start").len(), 1);

    // Found, but the setting is off (as on a working server where nothing was set).
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(f.server.called("thread/start").len(), 1);
    assert!(acp.params("session/new").is_empty());
}

#[tokio::test]
async fn the_sessions_of_codex_over_codex_acp_run_in_a_process_of_each_account_with_its_codex_home() {
    let mut f = Fixture::new();
    let _work = with_work(&f);
    let (acp, starts) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    // The process that reads codex-acp's models once Codex is found is not one of the sessions'.
    d.refresh_codex().await;
    until("the models", 5000, || d.codex_acp.models().is_some()).await;
    until("the process ended", 5000, || acp.world.lock().unwrap().running == 0).await;
    starts.lock().unwrap().clear();
    for (id, account) in [("w1", Some(WORK)), ("h1", None), ("w2", Some(WORK))] {
        let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, id, account)).await;
        assert_eq!(r["ok"], true, "{id} {r}");
    }
    assert_eq!(acp.params("session/new").len(), 3);
    let homes: Vec<Option<String>> = starts
        .lock()
        .unwrap()
        .iter()
        .map(|env| env.iter().find(|(k, _)| k == "CODEX_HOME").map(|(_, v)| v.clone()))
        .collect();
    assert_eq!(homes.len(), 2, "{homes:?}");
    assert!(
        homes[0]
            .as_deref()
            .is_some_and(|h| h.ends_with(&format!("codex/{WORK}"))),
        "{homes:?}"
    );
    // The default account ("home") runs with Codex's own CODEX_HOME.
    assert_eq!(homes[1], None);
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let accounts: Vec<Value> = last_sessions(&seen)
        .iter()
        .filter(|s| s["agent"] == "codex")
        .map(|s| s["account"].clone())
        .collect();
    assert_eq!(accounts.iter().filter(|a| **a == json!(WORK)).count(), 2);
    assert_eq!(accounts.iter().filter(|a| **a == json!("home")).count(), 1);
}

// ---- 4rtofl/Gasho.Daemon#347: past conversations, forks and names over codex-acp ----

/// A thread of Codex no session of Gasho has (one its app-server started: the same CODEX_HOME).
const PAST: &str = "019a0000-0000-7000-8000-000000000001";

fn history_of(r: &Value) -> Vec<(String, Value, String)> {
    r["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["sessionId"].as_str().unwrap().into(),
                c["agent"].clone(),
                c["title"].as_str().unwrap_or("").into(),
            )
        })
        .collect()
}

fn history_asked(id: &str, folder: &str) -> HubToDaemon {
    HubToDaemon::SessionHistory {
        request_id: id.into(),
        cwd: folder.into(),
        subfolders: None,
    }
}

fn resume_asked(id: &str, session_id: &str) -> HubToDaemon {
    HubToDaemon::SessionResume {
        request_id: id.into(),
        session_id: session_id.into(),
        account: None,
    }
}

fn texts_of(d: &Daemon, id: &str) -> Vec<String> {
    d.codex_acp
        .page(id, None, 1000)
        .0
        .into_iter()
        .flat_map(|e| e.blocks)
        .filter_map(|b| match b {
            gasho_protocol::TranscriptBlock::Text { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

// 1, 2, 7
#[tokio::test]
async fn with_the_setting_codex_acp_on_a_folders_past_conversations_of_codex_are_listed_and_opened_again_over_codex_acp()
 {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    acp.add_thread(
        PAST,
        &folder,
        Some("app-server の会話"),
        "2026-12-19T10:00:00Z",
        &[("user", "前の発言"), ("agent", "前の答え")],
    );
    // Codex is looked for now, not waited for.
    d.refresh_codex().await;
    assert!(d.codex_available());
    let r = ask(&d, &mut sent, &mut seen, history_asked("history", &folder)).await;
    assert_eq!(
        history_of(&r),
        [(PAST.to_string(), json!("codex"), "app-server の会話".to_string())]
    );
    assert_eq!(r["history"][0]["lastActivityAt"], 1_797_674_400_000_i64);
    assert_eq!(acp.params("session/list")[0]["cwd"], json!(folder));
    // Not over the app-server: Codex's threads are listed once.
    assert!(f.server.called("thread/list").is_empty());

    let r = ask(&d, &mut sent, &mut seen, resume_asked("resume", PAST)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": PAST }));
    assert!(d.codex_acp.has(PAST));
    assert!(!d.codex.has(PAST));
    assert_eq!(acp.params("session/load").len(), 1);
    assert!(f.server.called("thread/resume").is_empty());
    assert_eq!(texts_of(&d, PAST), ["前の発言", "前の答え"]);
    // It goes on over codex-acp.
    let r = ask(&d, &mut sent, &mut seen, typed("next", PAST, "続き")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the prompt", 5000, || acp.params("session/prompt").len() == 1).await;
    assert_eq!(acp.params("session/prompt")[0]["sessionId"], json!(PAST));
    // Open in Gasho, it is no longer among the past conversations.
    let r = ask(&d, &mut sent, &mut seen, history_asked("again", &folder)).await;
    assert!(history_of(&r).iter().all(|(id, ..)| id != PAST));
}

// 3, 4
#[tokio::test]
async fn with_the_setting_codex_acp_on_a_session_of_codex_over_codex_acp_is_forked_and_renamed_from_gashos_screen() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    let r = ask(&d, &mut sent, &mut seen, typed("one", &id, "一つめ")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the answer", 5000, || {
        texts_of(&d, &id).iter().any(|t| t.starts_with("応答：一つめ"))
    })
    .await;
    until("idle", 5000, || {
        d.codex_acp.sessions()[0].status == gasho_protocol::SessionStatus::Idle
    })
    .await;

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionFork {
            request_id: "fork".into(),
            session_id: id.clone(),
            name: None,
            account: None,
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let fork = r["sessionId"].as_str().unwrap().to_string();
    assert_ne!(fork, id);
    assert_eq!(acp.params("session/fork")[0]["sessionId"], json!(id));
    assert!(f.server.called("thread/fork").is_empty());
    let named = d
        .codex_acp
        .sessions()
        .into_iter()
        .find(|s| s.session_id == fork)
        .and_then(|s| s.name);
    assert_eq!(named.as_deref(), Some("一つめ のフォーク"));
    assert_eq!(texts_of(&d, &fork), texts_of(&d, &id));
    // Claude in Chrome is Claude Code's.
    let r = d
        .on_control(json!({ "op": "session.fork", "sessionId": id, "chrome": true }))
        .await;
    assert_eq!(
        r["error"],
        "Codex のセッションは、Claude in Chrome つきではフォークできません。"
    );

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionRename {
            request_id: "rename".into(),
            session_id: id.clone(),
            name: "調べもの".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        acp.params("session/set_title"),
        vec![json!({ "sessionId": id, "title": "調べもの" })]
    );
}

// 7
#[tokio::test]
async fn a_conversation_begun_over_codex_acp_is_opened_again_over_the_app_server_once_the_setting_is_off() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    let r = ask(&d, &mut sent, &mut seen, typed("one", &id, "一つめ")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the answer", 5000, || {
        texts_of(&d, &id).iter().any(|t| t.starts_with("応答：一つめ"))
    })
    .await;
    // Gasho lets go of it, and the setting is turned off.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionRemove {
            request_id: "remove".into(),
            session_id: id.clone(),
            via: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));
    crate::settings::set(f.tmp.path(), crate::settings::CODEX_ACP, false).unwrap();
    launched_over_the_app_server(&f, &d, &mut sent, &mut seen).await;
    let listed = {
        let (folder, id) = (folder.clone(), id.clone());
        move |_: &Value, _: &crate::codex_rpc::tests::Fake| {
            Ok(
                json!({ "data": [{ "id": id, "cwd": folder, "updatedAt": 500, "preview": "一つめ" }], "nextCursor": null }),
            )
        }
    };
    f.server.handle("thread/list", listed);
    let resumed = {
        let folder = folder.clone();
        move |p: &Value, _: &crate::codex_rpc::tests::Fake| {
            let id = p["threadId"].as_str().unwrap();
            Ok(json!({ "thread": { "id": id, "cwd": folder, "status": { "type": "idle" }, "preview": "一つめ" } }))
        }
    };
    f.server.handle("thread/resume", resumed);
    let r = ask(&d, &mut sent, &mut seen, history_asked("history", &folder)).await;
    assert!(
        history_of(&r)
            .iter()
            .any(|(i, agent, _)| *i == id && *agent == json!("codex"))
    );
    assert!(acp.params("session/list").is_empty());
    let r = ask(&d, &mut sent, &mut seen, resume_asked("resume", &id)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": id }));
    assert_eq!(f.server.called("thread/resume")[0]["threadId"], json!(id));
    assert!(d.codex.has(&id));
    assert!(!d.codex_acp.has(&id));
    assert!(acp.params("session/load").is_empty());
}

/// A session of Codex over the app-server, so that it is connected.
async fn launched_over_the_app_server(
    f: &Fixture,
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    seen: &mut Vec<Value>,
) {
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(d, sent, seen, launch_codex(&folder, "app-server", None)).await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
}

// ---- Codex's accounts and Just Chat over codex-acp (4rtofl/Gasho.Daemon#349) ----

/// The capabilities sent last once `ok` holds of them (emitted again until then).
async fn capabilities_until(
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    seen: &mut Vec<Value>,
    what: &str,
    ok: impl Fn(&Value) -> bool,
) -> Value {
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        d.emit_capabilities();
        sent_now(sent, seen);
        let caps = last_capabilities(seen);
        if ok(&caps) {
            return caps;
        }
        assert!(tokio::time::Instant::now() < end, "{what}: {caps}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn codex_accounts(caps: &Value) -> Vec<Value> {
    caps["accounts"]["codex"]["accounts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn login_start() -> HubToDaemon {
    HubToDaemon::AccountLoginStart {
        request_id: "login".into(),
        agent: AgentKind::Codex,
    }
}

/// The CODEX_HOME each process of the stand-in that read or logged in an account was started with (None: Codex's
/// own); the sessions' are in their Starts.
fn account_homes(f: &Fixture) -> Vec<Option<String>> {
    crate::daemon::antigravity::TEST_CODEX_ACP_ACCOUNTS
        .lock()
        .unwrap()
        .iter()
        .filter(|(bin, _)| *bin == f.codex_acp)
        .map(|(_, env)| env.iter().find(|(k, _)| k == "CODEX_HOME").map(|(_, v)| v.clone()))
        .collect()
}

#[tokio::test]
async fn with_codex_acp_on_a_login_of_codex_shows_the_page_and_the_code_codex_acp_gives() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    acp.world.lock().unwrap().logged_in = false;
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    // Codex is looked for now, not waited for.
    d.refresh_codex().await;
    let r = ask(&d, &mut sent, &mut seen, login_start()).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["login"]["url"], crate::codex_acp::fake::DEVICE_URL);
    assert_eq!(r["login"]["userCode"], crate::codex_acp::fake::DEVICE_CODE);
    assert_eq!(r["login"]["needsCode"], false);
    // Asked of codex-acp, with the URL elicitation Gasho takes for it; not of the app-server.
    let auth = acp.params("authenticate");
    assert_eq!(auth.len(), 1, "{auth:?}");
    assert_eq!(auth[0]["methodId"], "chat-gpt-device-code");
    let init = acp.params("initialize");
    // (A process of the account's sessions, which reads codex-acp's models, is not told it.)
    assert!(
        init.iter()
            .any(|i| i["clientCapabilities"]["elicitation"]["url"].is_object()),
        "{init:?}"
    );
    // In the folder of the account it logs in, as its CODEX_HOME.
    let folder = f.tmp.path().join("accounts/codex").to_string_lossy().into_owned();
    let homes = account_homes(&f);
    assert!(homes.iter().flatten().any(|h| h.starts_with(&folder)), "{homes:?}");
    // The login is shown with its page and code, as Codex's are now.
    let caps = capabilities_until(&d, &mut sent, &mut seen, "the login", |c| {
        c["accounts"]["codex"]["login"]["url"] == crate::codex_acp::fake::DEVICE_URL
    })
    .await;
    assert_eq!(
        caps["accounts"]["codex"]["login"]["userCode"],
        crate::codex_acp::fake::DEVICE_CODE
    );
}

#[tokio::test]
async fn with_codex_acp_on_a_login_once_finished_lists_the_account_logged_in_with_its_email_and_plan() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    {
        let mut w = acp.world.lock().unwrap();
        w.logged_in = false;
        // auth/status says "unknown" at first, and the state in auth/status_update.
        w.slow_status = true;
        w.email = "new@example.com".into();
        w.plan = "pro".into();
    }
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    d.refresh_codex().await;
    let r = ask(&d, &mut sent, &mut seen, login_start()).await;
    assert_eq!(r["ok"], true, "{r}");
    acp.approve_login();
    let caps = capabilities_until(&d, &mut sent, &mut seen, "the new account", |c| {
        codex_accounts(c).len() == 2 && c["accounts"]["codex"]["login"].is_null()
    })
    .await;
    let added = &codex_accounts(&caps)[1];
    assert_eq!(added["status"], "available", "{caps}");
    assert_eq!(added["email"], "new@example.com", "{caps}");
    assert_eq!(added["plan"], "pro", "{caps}");
    // Kept, with its folder.
    let id = added["id"].as_str().unwrap();
    assert!(f.tmp.path().join("accounts/codex").join(id).is_dir());
    // The person's login is never read nor told.
    assert!(!caps.to_string().contains("auth.json"));
}

#[tokio::test]
async fn with_codex_acp_on_giving_a_login_up_cancels_its_request_in_codex_acp_and_ends_it() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    acp.world.lock().unwrap().logged_in = false;
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    d.refresh_codex().await;
    let r = ask(&d, &mut sent, &mut seen, login_start()).await;
    assert_eq!(r["ok"], true, "{r}");
    let login_id = r["login"]["loginId"].as_str().unwrap().to_string();
    let request = acp.received("authenticate")[0]["id"].clone();
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::AccountLoginCancel {
            request_id: "cancel".into(),
            login_id,
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    until("the cancel", 5000, || {
        acp.params("$/cancel_request").iter().any(|p| p["requestId"] == request)
    })
    .await;
    let caps = capabilities_until(&d, &mut sent, &mut seen, "no login", |c| {
        c["accounts"]["codex"]["login"].is_null()
    })
    .await;
    assert_eq!(codex_accounts(&caps).len(), 1, "{caps}");
    // Its folder is taken away, and approving it afterwards saves nothing.
    acp.approve_login();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let left = std::fs::read_dir(f.tmp.path().join("accounts/codex"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(left, 0);
    let caps = capabilities_until(&d, &mut sent, &mut seen, "still home alone", |_| true).await;
    assert_eq!(codex_accounts(&caps).len(), 1, "{caps}");
}

#[tokio::test]
async fn with_codex_acp_on_a_logout_goes_to_codex_acp_and_the_account_shows_logged_out() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    d.refresh_codex().await;
    capabilities_until(&d, &mut sent, &mut seen, "home logged in", |c| {
        codex_accounts(c).first().is_some_and(|a| a["status"] == "available")
    })
    .await;
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::AccountLogout {
            request_id: "logout".into(),
            agent: AgentKind::Codex,
            account: "home".into(),
            force: None,
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(acp.received("logout").len(), 1);
    // In Codex's own CODEX_HOME, as "home" runs.
    let homes = account_homes(&f);
    assert!(!homes.is_empty() && homes.iter().all(Option::is_none), "{homes:?}");
    let caps = capabilities_until(&d, &mut sent, &mut seen, "home logged out", |c| {
        codex_accounts(c)
            .first()
            .is_some_and(|a| a["status"] == "loginRequired")
    })
    .await;
    assert!(codex_accounts(&caps)[0]["email"].is_null(), "{caps}");
}

/// The usage sent after the first `from` messages seen.
async fn next_usage(sent: &mut UnboundedReceiver<String>, seen: &mut Vec<Value>, from: usize) -> Value {
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        sent_now(sent, seen);
        if let Some(u) = seen[from..].iter().find(|m| m["type"] == "usage") {
            return u.clone();
        }
        assert!(tokio::time::Instant::now() < end, "no usage");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn with_codex_acp_on_the_usage_comes_from_quota_status_as_now_and_is_shown_again_on_an_update() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    acp.world.lock().unwrap().quota = Some(crate::codex_acp::fake::FakeCodexAcp::quota_of(42.0));
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let usage = |d: &Arc<Daemon>| {
        d.on_hub_message(HubToDaemon::UsageGet {
            agent: Some(gasho_protocol::UsageAgent::Codex),
            account: Some("home".into()),
        })
    };
    // The account's, before any session runs: read with quota/status, in the shape of Codex's limits.
    sent_now(&mut sent, &mut seen);
    let from = seen.len();
    usage(&d);
    let u = next_usage(&mut sent, &mut seen, from).await;
    assert_eq!(u["codex"]["primary"]["percent"], 42.0, "{u}");
    assert_eq!(u["codex"]["primary"]["minutes"], 300, "{u}");
    assert_eq!(u["codex"]["primary"]["resetsAt"], 1_797_789_600_000_i64, "{u}");
    assert_eq!(u["codex"]["secondary"]["percent"], 3.0, "{u}");
    assert_eq!(u["codex"]["secondary"]["minutes"], 10080, "{u}");
    assert_eq!(u["codex"]["plan"], "plus", "{u}");
    assert!(!acp.received("quota/status").is_empty());

    // A session shows them as a session of Codex shows them.
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "launch", None)).await;
    assert_eq!(r["ok"], true, "{r}");
    let percent = |d: &Arc<Daemon>| {
        d.codex_acp.sessions()[0]
            .codex_limits
            .as_ref()
            .and_then(|l| l.primary.as_ref().map(|w| w.percent))
    };
    until("the session's limits", 5000, || percent(&d) == Some(42.0)).await;

    // codex-acp tells them again: shown again, in the session and for the account.
    acp.world.lock().unwrap().quota = Some(crate::codex_acp::fake::FakeCodexAcp::quota_of(55.0));
    acp.notify(
        "quota/status_update",
        crate::codex_acp::fake::FakeCodexAcp::quota_of(55.0),
    );
    until("the update", 5000, || percent(&d) == Some(55.0)).await;
    sent_now(&mut sent, &mut seen);
    let from = seen.len();
    usage(&d);
    let u = next_usage(&mut sent, &mut seen, from).await;
    assert_eq!(u["codex"]["primary"]["percent"], 55.0, "{u}");
}

#[tokio::test]
async fn with_codex_acp_on_a_chat_of_codex_runs_over_codex_acp_read_only_without_approvals_and_searching_the_web() {
    let mut f = Fixture::new();
    let (acp, starts) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let folder = f.folder.to_string_lossy().into_owned();
    // A chat in a folder of its own, as Just Chat makes one: a session started in a chat's folder is a chat too.
    let chat_folder = f.tmp.path().join("chat");
    std::fs::create_dir_all(&chat_folder).unwrap();
    let chat_folder = chat_folder.to_string_lossy().into_owned();
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "chat".into(),
            cwd: chat_folder.clone(),
            name: None,
            trust: Some(true),
            agent: Some(AgentKind::Codex),
            effort: None,
            model: None,
            profile: Some(gasho_protocol::SessionProfile::Chat),
            account: None,
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    let chat = r["sessionId"].as_str().unwrap().to_string();
    assert!(f.server.called("thread/start").is_empty());
    // As a thread of Codex that is a chat is started now: read-only, never asking, searching the web live. In a
    // process of its own, given them as Codex's config; the mode is never picked (it would bring its approvals).
    let config_of = |env: &Vec<(String, String)>| {
        env.iter()
            .find(|(k, _)| k == "CODEX_CONFIG")
            .map(|(_, v)| serde_json::from_str::<Value>(v).unwrap())
    };
    let chat_config = starts.lock().unwrap().iter().find_map(config_of);
    assert_eq!(
        chat_config,
        Some(json!({ "sandbox_mode": "read-only", "approval_policy": "never", "web_search": "live" }))
    );
    let new = acp.params("session/new");
    assert_eq!(new.len(), 1);
    assert!(new[0].get("systemPrompt").is_none(), "{}", new[0]);
    assert_eq!(new[0]["mcpServers"], json!([]), "{}", new[0]);
    let modes = new[0]["configOptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["configId"] == "mode")
        .count();
    assert_eq!(modes, 0, "{}", new[0]);
    assert!(acp.received("session/set_mode").is_empty());
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == json!(chat)).expect("listed");
    assert_eq!(s["profile"], "chat", "{s}");

    // It is talked to as any session of Codex over codex-acp.
    let r = ask(&d, &mut sent, &mut seen, typed("hi", &chat, "こんにちは")).await;
    assert_eq!(r["ok"], true, "{r}");
    until("the prompt", 5000, || acp.params("session/prompt").len() == 1).await;

    // A session that is not a chat, started after it in another folder, runs in the account's own process, without
    // that config.
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "work", None)).await;
    assert_eq!(r["ok"], true, "{r}");
    // Which process that is (a new one, or one that read codex-acp's models) varies: what is seen is the process
    // each session/new came over.
    until("the session", 5000, || acp.params("session/new").len() == 2).await;
    let configs: Vec<Option<Value>> = acp.envs_of("session/new").iter().map(config_of).collect();
    assert_eq!(configs.len(), 2, "{configs:?}");
    assert!(configs[0].is_some(), "the chat: {configs:?}");
    assert!(configs[1].is_none(), "not a chat: {configs:?}");
}

/// Codex lists one model.
fn list_sol(f: &Fixture) {
    f.server.handle("model/list", |_, _| {
        Ok(
            json!({ "data": [{ "id": "gpt-6.2-sol", "model": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol",
            "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }],
            "defaultReasoningEffort": "low" }], "nextCursor": null }),
        )
    });
}

/// orchestration_roster's answer to the session whose key is `key`.
async fn rostered(d: &Arc<Daemon>, key: &Value) -> Value {
    let call = json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_roster", "arguments": {} });
    let r = d.on_control(call).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn a_session_of_codex_started_with_orchestration_is_told_the_models_codex_lists_with_their_effort_levels() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    list_sol(&f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let launch = json!({ "type": "session.launch", "requestId": "on", "cwd": f.folder, "agent": "codex", "orchestration": true });
    let r = ask(&d, &mut sent, &mut seen, serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let start = f.server.called("thread/start")[0].clone();
    let server = &start["config"]["mcp_servers.gasho"];
    assert_eq!(server["args"], json!(["mcp", "--tools", "visuals,steps,orchestration"]));
    let rule = start["developerInstructions"].as_str().unwrap();
    assert!(rule.ends_with(crate::orchestration::RULE_TEXT), "{rule}");
    until("the models", 5000, || d.codex.models().is_some()).await;

    let roster = rostered(&d, &server["env"]["GASHO_SCREEN_KEY"]).await;
    let models = roster["models"].as_array().unwrap();
    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(
        (&models[0]["agent"], &models[0]["model"], &models[0]["efforts"]),
        (&json!("codex"), &json!("gpt-6.2-sol"), &json!(["low", "high"]))
    );
}

// 4rtofl/Gasho.Daemon#512
#[tokio::test]
async fn the_person_is_asked_about_a_session_of_codex_with_orchestration_that_stops_at_its_usage_limit() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    list_sol(&f);
    let (d, mut sent) = f.daemon();
    let launch = json!({ "type": "session.launch", "requestId": "on", "cwd": f.folder, "agent": "codex", "orchestration": true });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let asked = || d.plugin_sessions().remove(0).handoff;
    let error = json!({ "message": "x", "codexErrorInfo": "usageLimitExceeded" });
    let turn = json!({ "turn": { "id": "turn-1", "status": "failed", "error": error } });
    f.server.notify("turn/completed", turn);
    until("the question", 15_000, || asked().is_some()).await;
    let h = asked().unwrap();
    assert_eq!(
        (h.limit.agent, h.limit.kind),
        (AgentKind::Codex, gasho_protocol::OrchestrationLimitKind::Reached)
    );
    // All the models of Codex are under its limit, and no other agent is here.
    assert!(h.candidates.is_empty(), "{h:?}");
    assert_eq!(f.server.called("thread/start").len(), 1);
}

#[tokio::test]
async fn a_session_of_codex_given_to_another_parent_keeps_it() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    launched(&f, &d, &mut sent, &mut Vec::new()).await;
    let parent = SessionParent {
        session_id: "next".into(),
        cwd: "/w".into(),
    };
    d.codex.set_parent(&[THREAD.to_string()], &parent).await;
    assert_eq!(d.codex.sessions()[0].launched_by.as_ref(), Some(&parent));
    let kept = std::fs::read_to_string(f.tmp.path().join("codex-threads.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept[0]["launchedBy"], json!({ "sessionId": "next", "cwd": "/w" }));
}

#[tokio::test]
async fn the_models_of_codex_are_read_for_the_roster_before_any_session_of_codex_has_run() {
    let f = Fixture::new();
    f.server.handle("model/list", |_, _| Err("no models".into()));
    let (d, _sent) = f.daemon();
    let mut giver = crate::managed::ManagedSession::new("claude-1", "t-1", 1, &f.folder.to_string_lossy(), "作業");
    giver.orchestration = true;
    d.managed().add(giver);
    d.bind_screen_key("k", "claude-1");
    d.refresh_codex().await;
    assert_eq!(d.codex.models(), None);

    // Codex does not say them: it is told of, with why.
    let roster = rostered(&d, &json!("k")).await;
    assert_eq!(roster["models"], json!([]));
    assert_eq!(roster["unread"][0]["agent"], "codex", "{roster}");
    assert!(roster["unread"][0]["reason"].as_str().is_some_and(|r| !r.is_empty()));

    list_sol(&f);
    let roster = rostered(&d, &json!("k")).await;
    assert!(roster.get("unread").is_none(), "{roster}");
    let models = roster["models"].as_array().unwrap();
    assert_eq!(models.len(), 1, "{models:?}");
    assert_eq!(
        (&models[0]["agent"], &models[0]["model"]),
        (&json!("codex"), &json!("gpt-6.2-sol"))
    );
    assert!(f.server.called("thread/start").is_empty());
}

// ---- the models Codex offers, read as gasho-daemon starts (4rtofl/Gasho.Daemon#565) ----

/// What `run` does of Codex as gasho-daemon starts.
async fn codex_looked_for(d: &Arc<Daemon>) {
    d.start_codex().await;
    d.refresh_codex().await;
}

/// The models of Codex, once the capabilities tell them.
async fn models_told(sent: &mut UnboundedReceiver<String>) -> Value {
    let mut seen = Vec::new();
    let models = |seen: &[Value]| codex_told(seen).and_then(|c| c.get("models").cloned());
    until("the models", 5000, || {
        sent_now(sent, &mut seen);
        models(&seen).is_some()
    })
    .await;
    models(&seen).unwrap()
}

// 1
#[tokio::test]
async fn with_no_session_of_codex_its_models_and_effort_levels_are_told_as_gasho_daemon_starts() {
    let f = Fixture::new();
    list_sol(&f);
    let (d, mut sent) = f.daemon();
    codex_looked_for(&d).await;
    assert_eq!(
        models_told(&mut sent).await,
        json!([{ "id": "gpt-6.2-sol", "name": "GPT-6.2-Sol", "efforts": ["low", "high"], "defaultEffort": "low" }])
    );
    // No session of Codex uses the app-server: it is left again.
    until("left", 5000, || f.server.clients() == 0).await;
}

// 2
#[tokio::test]
async fn with_only_a_hibernated_session_of_codex_its_models_are_told_as_gasho_daemon_starts_and_it_stays_hibernated() {
    let f = Fixture::new();
    list_sol(&f);
    let kept = json!([{ "threadId": THREAD, "cwd": f.folder, "launchedAt": 1, "hibernated": { "at": 2 } }]);
    std::fs::write(f.tmp.path().join("codex-threads.json"), kept.to_string()).unwrap();
    let (d, mut sent) = f.daemon();
    codex_looked_for(&d).await;
    assert_eq!(
        models_told(&mut sent).await,
        json!([{ "id": "gpt-6.2-sol", "name": "GPT-6.2-Sol", "efforts": ["low", "high"], "defaultEffort": "low" }])
    );
    assert!(f.server.called("thread/resume").is_empty());
    assert_eq!(
        d.codex.sessions()[0].hibernation,
        Some(gasho_protocol::SessionInfoHibernation::Hibernated)
    );
}

// 3
#[tokio::test]
async fn without_codex_or_its_login_no_app_server_is_started_for_its_models_as_gasho_daemon_starts() {
    for installed in [true, false] {
        let f = Fixture::new();
        list_sol(&f);
        let (codex, asked) = (f.tmp.path().join("codex"), f.tmp.path().join("asked"));
        if installed {
            crate::util::write_program(
                &codex,
                &format!(
                    "#!/bin/sh\ncase \"$1 $2\" in\n'--version '*) echo 'codex-cli 0.170.0';;\n'login '*) echo 'Not logged in' >&2; exit 1;;\n'app-server daemon') echo \"$3\" >> '{}'; echo '{}';;\nesac\n",
                    asked.display(),
                    json!({ "status": "started", "socketPath": f.server.socket })
                ),
            );
        } else {
            std::fs::remove_file(&codex).unwrap();
        }
        let (d, _sent) = f.daemon();
        codex_looked_for(&d).await;
        assert_eq!(
            d.codex_info().map(|c| c.status),
            installed.then_some(gasho_protocol::AgentStatus::LoginRequired)
        );
        // It would be started in the background.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!asked.exists(), "installed: {installed}");
        assert!(f.server.called("model/list").is_empty(), "installed: {installed}");
    }
}

#[tokio::test]
async fn with_codex_acp_on_its_models_are_told_as_gasho_daemon_starts_and_the_app_server_is_not_asked() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    list_sol(&f);
    let (d, mut sent) = f.daemon();
    codex_looked_for(&d).await;
    let models = models_told(&mut sent).await;
    assert_eq!(models[0]["id"], crate::codex_acp::fake::MODELS[0].0, "{models}");
    assert!(!acp.params("session/options").is_empty());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(f.server.called("model/list").is_empty());
}

#[tokio::test]
async fn a_codex_that_does_not_say_its_models_is_not_asked_again_each_time_it_is_looked_for() {
    let f = Fixture::new();
    f.server.handle("model/list", |_, _| Err("no models".into()));
    let (d, _sent) = f.daemon();
    codex_looked_for(&d).await;
    let asked = || f.server.called("model/list").len();
    until("asked and left", 5000, || asked() > 0 && f.server.clients() == 0).await;
    let before = asked();
    d.refresh_codex().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(asked(), before);
}

// ---- a worktree a thread is starting in (worktrees.remove-unused, 4rtofl/Gasho.Daemon#475, 14) ----

/// Has `method` answered with `answer` only once the sender is dropped. In a runtime of several threads.
fn held(f: &Fixture, method: &str, answer: Value) -> std::sync::mpsc::Sender<()> {
    let (go, gone) = std::sync::mpsc::channel();
    let gone = std::sync::Mutex::new(gone);
    f.server.handle(method, move |_, _| {
        let _ = tokio::task::block_in_place(|| gone.lock().unwrap().recv_timeout(Duration::from_secs(20)));
        Ok(answer.clone())
    });
    go
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_folder_a_thread_of_codex_is_started_forked_or_opened_again_in_is_told_to_have_a_session_starting() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    d.refresh_wait().await;
    let folder = f.folder.to_string_lossy().into_owned();
    let top = std::fs::canonicalize(&f.folder).unwrap();
    let starting = async || {
        let why = d.worktree_in_use(&top, Duration::ZERO).await;
        why.is_some_and(|w| w.contains("起動している途中"))
    };
    let thread = |id: &str| json!({ "id": id, "cwd": folder, "status": { "type": "idle" }, "name": null });
    let answer = |id: &str| json!({ "thread": thread(id), "model": "gpt-test" });
    assert!(!starting().await);

    let go = held(&f, "thread/start", answer(THREAD));
    let (at, cwd) = (d.clone(), folder.clone());
    let started = tokio::spawn(async move {
        let (kind, name) = (AgentKind::Codex, Some("調査"));
        at.launch_agent(
            kind,
            &cwd,
            name,
            None,
            None,
            None,
            None,
            None,
            None,
            StartOptions::default(),
        )
        .await
    });
    until("the start", 10_000, || !f.server.called("thread/start").is_empty()).await;
    assert!(starting().await);
    drop(go);
    let r = started.await.unwrap();
    assert!(r.ok, "{r:?}");
    assert!(!starting().await);

    let go = held(&f, "thread/fork", answer("fork-1"));
    let at = d.clone();
    let forked = tokio::spawn(async move { at.fork(THREAD, Some("調査の写し"), None, None).await });
    until("the fork", 10_000, || !f.server.called("thread/fork").is_empty()).await;
    assert!(starting().await);
    drop(go);
    let r = forked.await.unwrap();
    assert!(r.ok, "{r:?}");
    crate::util::assert_logged(
        &format!("forked Codex's thread {THREAD} as \"調査の写し\" (fork-1)"),
        &format!("forked Codex's thread {THREAD} as \"…\" (fork-1)"),
    );
    assert!(!starting().await);

    // Codex tells the folder of a thread it has kept.
    let read = json!({ "thread": thread("old") });
    f.server.handle("thread/read", move |_, _| Ok(read.clone()));
    let go = held(&f, "thread/resume", answer("old"));
    let at = d.clone();
    let opened = tokio::spawn(async move { at.resume("old", None).await });
    until("the opening", 10_000, || !f.server.called("thread/resume").is_empty()).await;
    assert!(starting().await);
    drop(go);
    let r = opened.await.unwrap();
    assert!(r.ok, "{r:?}");
    assert!(!starting().await);
}

// 4rtofl/Gasho.Daemon#511: what it had said until then was told as its answer.
#[tokio::test]
async fn a_subtask_on_codex_whose_turn_was_cut_is_told_as_failed_with_what_it_had_said_and_as_done_once_it_went_on() {
    told_as_failed_until_it_goes_on(json!({ "id": "turn-1", "status": "interrupted" }), "途中で中断").await;
}

// 4rtofl/Gasho.Daemon#563: the same.
#[tokio::test]
async fn a_subtask_on_codex_whose_turn_failed_is_told_as_failed_with_the_error_and_as_done_once_it_went_on() {
    let error = json!({ "message": "stream disconnected before completion", "codexErrorInfo": "other" });
    let turn = json!({ "id": "turn-1", "status": "failed", "error": error });
    told_as_failed_until_it_goes_on(turn, "stream disconnected before completion").await;
}

/// Starts THREAD as a subtask on Codex that a session of Claude Code, with the screen key "k", gave.
async fn given_to_codex(f: &Fixture, d: &Arc<Daemon>) {
    let folder = f.folder.to_string_lossy().into_owned();
    let mut giver = crate::managed::ManagedSession::new("claude-1", "t-1", 1, &folder, "作業");
    giver.orchestration = true;
    d.managed().add(giver);
    d.bind_screen_key("k", "claude-1");
    f.server.handle("config/read", |_, _| Ok(json!({ "config": {} })));
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Read,
            isolation: Isolation::Read,
            foreign: false,
            elsewhere: false,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    };
    let parent = SessionParent {
        session_id: "claude-1".into(),
        cwd: folder.clone(),
    };
    d.codex
        .launch(&folder, None, None, None, None, Some(parent), false, &options, None)
        .await
        .unwrap();
}

/// What orchestration_collect, with `arguments`, tells the session that gave it of that subtask.
async fn told_of_codex(d: &Arc<Daemon>, arguments: Value) -> Value {
    let call =
        json!({ "op": "orchestration.call", "key": "k", "tool": "orchestration_collect", "arguments": arguments });
    let r = d.on_control(crate::control::parse_request(&call).unwrap()).await;
    let answer: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    answer["subtasks"][0].clone()
}

/// A subtask on Codex that said something in `turn`, the first one, is told as failed for `why` with it, and as done
/// once it went on.
async fn told_as_failed_until_it_goes_on(turn: Value, why: &str) {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    given_to_codex(&f, &d).await;
    let user = |id: &str, text: &str| json!({ "type": "userMessage", "id": id, "content": [{ "type": "text", "text": text }] });
    let agent = |id: &str, text: &str| json!({ "type": "agentMessage", "id": id, "text": text });
    let items = json!([
        { "turnId": "turn-1", "item": user("u1", "調べて") },
        { "turnId": "turn-1", "item": agent("m1", "調べはじめました。") },
    ]);
    f.server.handle("thread/items/list", move |_, _| {
        Ok(json!({ "data": items, "nextCursor": null }))
    });
    f.server.handle("thread/turns/list", move |_, _| {
        Ok(json!({ "data": [turn], "nextCursor": null }))
    });
    let told = async || told_of_codex(&d, json!({})).await;
    let cut = told().await;
    assert_eq!(
        (&cut["status"], &cut["reply"]),
        (&json!("failed"), &json!("調べはじめました。")),
        "{cut}"
    );
    assert!(cut["error"].as_str().unwrap().contains(why), "{cut}");

    // The person has it go on.
    for (method, params) in [
        ("turn/started", json!({ "turn": { "id": "turn-2" } })),
        ("item/completed", json!({ "item": user("u2", "続けて") })),
        // Not of its reply (4rtofl/Gasho.Daemon#571).
        ("item/completed", json!({ "item": agent("m2", "続きを調べます。") })),
        ("item/completed", json!({ "item": agent("m3", "調べおわりました。") })),
        (
            "turn/completed",
            json!({ "turn": { "id": "turn-2", "status": "completed", "items": [] } }),
        ),
    ] {
        f.server.notify(method, params);
    }
    let mut seen = Vec::new();
    until("the end of the turn", 5000, || {
        sent_now(&mut sent, &mut seen);
        let ended = |m: &Value| m["type"] == "hook" && m["event"]["event"] == "Stop";
        seen.iter().any(ended)
    })
    .await;
    let done = told().await;
    assert_eq!(
        (&done["status"], &done["reply"]),
        (&json!("done"), &json!("調べおわりました。")),
        "{done}"
    );
}

// 4rtofl/Gasho.Daemon#622
#[tokio::test]
async fn a_subtask_on_codex_that_ended_goes_on_with_what_session_send_sends_and_is_told_by_that_turn() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    given_to_codex(&f, &d).await;
    let user = |id: &str, text: &str| json!({ "type": "userMessage", "id": id, "content": [{ "type": "text", "text": text }] });
    let agent = |id: &str, text: &str| json!({ "type": "agentMessage", "id": id, "text": text });
    let items = json!([
        { "turnId": "turn-0", "item": user("u1", "実装して") },
        { "turnId": "turn-0", "item": agent("m1", "実装しました。") },
    ]);
    f.server.handle("thread/items/list", move |_, _| {
        Ok(json!({ "data": items, "nextCursor": null }))
    });
    f.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "turn-0", "status": "completed" }], "nextCursor": null }))
    });
    let first = told_of_codex(&d, json!({})).await;
    assert_eq!(
        (&first["status"], &first["reply"]),
        (&json!("done"), &json!("実装しました。")),
        "{first}"
    );

    let send = json!({ "op": "session.input", "sessionId": THREAD, "text": "指摘を直して" });
    let r = d.on_control(send).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let started = f.server.called("turn/start");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["threadId"], THREAD);
    let working = async |when: &str| {
        let t = told_of_codex(&d, json!({ "waitSeconds": 0 })).await;
        assert_eq!(
            (&t["status"], &t["reply"]),
            (&json!("working"), &Value::Null),
            "{when}: {t}"
        );
    };
    working("just after it was sent").await;
    for (method, params) in [
        ("turn/started", json!({ "turn": { "id": "turn-1" } })),
        ("item/completed", json!({ "item": user("u2", "指摘を直して") })),
        ("item/completed", json!({ "item": agent("m2", "直しはじめます。") })),
    ] {
        f.server.notify(method, params);
    }
    working("on the way").await;
    for (method, params) in [
        ("item/completed", json!({ "item": agent("m3", "直しました。") })),
        (
            "turn/completed",
            json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
        ),
        ("thread/status/changed", json!({ "status": { "type": "idle" } })),
    ] {
        f.server.notify(method, params);
    }
    let then = told_of_codex(&d, json!({})).await;
    assert_eq!(
        (&then["status"], &then["reply"]),
        (&json!("done"), &json!("直しました。")),
        "{then}"
    );
}

// 4rtofl/Gasho.Daemon#554
#[tokio::test]
async fn a_subtask_on_codex_is_marked_as_failed_once_it_was_stopped_and_as_done_once_the_next_turn_ended() {
    let user = |id: &str| json!({ "type": "userMessage", "id": id, "content": [{ "type": "text", "text": "調べて" }] });
    let agent = |id: &str| json!({ "type": "agentMessage", "id": id, "text": "調べました。" });
    // Stopped with a part of its answer written, and before any of it was; and ended with an error (#563).
    for (begun, stopped) in [(true, "interrupted"), (false, "interrupted"), (true, "failed")] {
        let f = Fixture::new();
        // As orchestration_delegate keeps it.
        let given = json!({ THREAD: {
            "task": { "prompt": "調べて", "isolation": "read" }, "name": "調査", "cwd": f.folder,
            "on": { "agent": "codex", "model": "gpt-6.3-astra" }, "tried": [], "rerouted": [], "before": [],
        } });
        std::fs::write(f.tmp.path().join("subtasks.json"), given.to_string()).unwrap();
        let (d, _sent) = f.daemon();
        let folder = f.folder.to_string_lossy().into_owned();
        let options = StartOptions::default();
        d.codex
            .launch(&folder, None, None, None, None, None, false, &options, None)
            .await
            .unwrap();
        let info = || {
            d.plugin_sessions()
                .into_iter()
                .find(|s| s.session_id == THREAD)
                .unwrap()
        };
        let marked = || serde_json::to_value(info()).unwrap()["subtask"].clone();
        // What the thread has, for when it is read; what it gains is told too.
        let said = |turn: &str, items: &[Value]| {
            let all: Vec<Value> = items.iter().map(|i| json!({ "turnId": turn, "item": i })).collect();
            f.server.handle("thread/items/list", move |_, _| {
                Ok(json!({ "data": all, "nextCursor": null }))
            });
            for i in items {
                f.server.notify("item/completed", json!({ "item": i }));
            }
        };
        // Codex tells the status by itself, before the start of a turn and after its end.
        let is_now = |status: Value| f.server.notify("thread/status/changed", json!({ "status": status }));
        let starts = async |turn: &str| {
            is_now(json!({ "type": "active", "activeFlags": [] }));
            f.server.notify("turn/started", json!({ "turn": { "id": turn } }));
            until("the turn", 5000, || {
                info().status == gasho_protocol::SessionStatus::Busy
            })
            .await;
            assert_eq!(marked(), json!({ "firstSessionId": THREAD }));
        };
        let ends = |turn: &str, status: &str| {
            let error = (status == "failed").then(|| json!({ "message": "stream disconnected" }));
            let t = json!({ "id": turn, "status": status, "items": [], "error": error });
            let all = json!([t]);
            f.server.handle("thread/turns/list", move |_, _| {
                Ok(json!({ "data": all, "nextCursor": null }))
            });
            f.server.notify("turn/completed", json!({ "turn": t }));
            is_now(json!({ "type": "idle" }));
        };
        starts("turn-1").await;
        said(
            "turn-1",
            &if begun {
                vec![user("u1"), agent("m1")]
            } else {
                vec![user("u1")]
            },
        );
        ends("turn-1", stopped);
        until("the stop", 10_000, || marked()["outcome"] == "failed").await;

        starts("turn-2").await;
        said("turn-2", &[user("u2"), agent("m2")]);
        ends("turn-2", "completed");
        until("the end", 10_000, || marked()["outcome"] == "done").await;
    }
}

// ---- Fast, Plan, a goal and the orchestration tools with an input (4rtofl/Gasho.Daemon#585) ----

/// session.input of `text` to the thread, with the fields of `more`: its answer.
async fn sent_with(
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    seen: &mut Vec<Value>,
    text: &str,
    more: Value,
) -> Value {
    let mut m = json!({ "type": "session.input", "requestId": text, "sessionId": THREAD, "text": text });
    m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    ask(d, sent, seen, serde_json::from_value(m).unwrap()).await
}

#[tokio::test]
async fn codexs_operations_have_fast_once_a_model_has_it_and_an_input_switches_what_they_say() {
    let f = Fixture::new();
    f.server.handle("model/list", |_, _| {
        Ok(
            json!({ "data": [{ "id": "gpt-test", "model": "gpt-test", "displayName": "GPT-T",
            "supportedReasoningEfforts": [{ "reasoningEffort": "low" }],
            "serviceTiers": [{ "id": "priority", "name": "Fast" }] }], "nextCursor": null }),
        )
    });
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    launched(&f, &d, &mut sent, &mut seen).await;
    until("the models", 5000, || {
        sent_now(&mut sent, &mut seen);
        codex_told(&seen).is_some_and(|c| c.get("models").is_some())
    })
    .await;
    let codex = codex_told(&seen).unwrap();
    assert_eq!(codex["models"][0]["fast"], true);
    assert_eq!(
        codex["operations"],
        json!([
            "files",
            "skills",
            "shell",
            "fork",
            "background",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration",
            "model",
            "effort",
            "fast"
        ])
    );
    let features = &seen.iter().rev().find(|m| m["type"] == "capabilities").unwrap()["features"];
    for f in ["fast", "plan", "goal", "orchestration"] {
        assert!(features.as_array().unwrap().contains(&json!(f)), "{features}");
    }

    let more = json!({ "fast": true, "plan": true, "goal": true, "via": "gasho" });
    let r = sent_with(&d, &mut sent, &mut seen, "試験が通るまで直す", more).await;
    assert_eq!(r, json!({ "ok": true, "queued": false }));
    assert_eq!(
        f.server.called("turn/start")[0]["input"][0]["text"],
        "試験が通るまで直す"
    );
    assert_eq!(f.server.called("thread/goal/set")[0]["objective"], "試験が通るまで直す");
    until("the session", 5000, || {
        sent_now(&mut sent, &mut seen);
        last_sessions(&seen)
            .iter()
            .any(|s| s["sessionId"] == THREAD && s["fast"] == true && s["plan"] == true)
    })
    .await;
}

#[tokio::test]
async fn a_command_to_codex_is_no_goal_and_runs_as_it_is() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    launched(&f, &d, &mut sent, &mut seen).await;
    let r = sent_with(&d, &mut sent, &mut seen, "!ls", json!({ "goal": true })).await;
    assert_eq!((&r["ok"], &r["unapplied"]), (&json!(true), &json!(["goal"])));
    assert!(r["warning"].as_str().unwrap().contains("コマンド"), "{r}");
    assert_eq!(f.server.called("thread/shellCommand")[0]["command"], "ls");
    assert!(f.server.called("thread/goal/set").is_empty());
}

// ---- why Codex does not start, in the log (4rtofl/Gasho.Daemon#637) ----

/// Checks that `r` failed with `error`, and that the log has `line` with why: `shown` on stdout, `kept` in its files.
fn refused(r: &gasho_protocol::CommandResult, error: &str, line: &str, shown: &str, kept: &str) {
    assert_eq!(r.error.as_deref(), Some(error));
    crate::util::assert_logged(&format!("{line} {shown}"), &format!("{line} {kept}"));
}

async fn launched_in(f: &Fixture, d: &Arc<Daemon>) -> gasho_protocol::CommandResult {
    let cwd = f.folder.to_string_lossy().into_owned();
    let (kind, options) = (AgentKind::Codex, StartOptions::default());
    d.launch_agent(kind, &cwd, None, None, None, None, None, None, None, options)
        .await
}

#[tokio::test]
async fn why_codex_does_not_start_has_in_the_files_of_the_log_what_was_asked_of_it_and_the_code_of_its_answer() {
    const WHY: &str = "no seat for Margie";
    const LINE: &str = "could not start a session of Codex";
    let error = format!("Codex のセッションを起動できませんでした：{WHY}");
    // The app-server takes no thread.
    let f = Fixture::new();
    f.server.handle("thread/start", |_, _| Err(WHY.into()));
    let (d, _sent) = f.daemon();
    let r = launched_in(&f, &d).await;
    refused(&r, &error, LINE, WHY, "thread/start: … (code -32600)");
    // It takes no client.
    let f = Fixture::new();
    f.server.handle("initialize", |_, _| Err(WHY.into()));
    let (d, _sent) = f.daemon();
    let r = launched_in(&f, &d).await;
    refused(&r, &error, LINE, WHY, "initialize: … (code -32600)");
    // It does not start.
    let f = Fixture::new();
    let codex = f.tmp.path().join("codex");
    crate::util::write_program(
        &codex,
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) echo '{WHY}' >&2; exit 7;;\nesac\n"
        ),
    );
    let (d, _sent) = f.daemon();
    let r = launched_in(&f, &d).await;
    let why = format!("Command failed: {} app-server daemon start\n{WHY}\n", codex.display());
    let error = format!("Codex のセッションを起動できませんでした：{why}");
    refused(&r, &error, LINE, &why, "codex app-server daemon start: … (exit code 7)");
    assert_eq!(crate::util::kept_with("Margie"), Vec::<String>::new());
}

#[tokio::test]
async fn why_a_thread_is_not_forked_nor_opened_again_has_the_code_of_codexs_answer_in_the_files_of_the_log() {
    const WHY: &str = "no seat for Southridge";
    let f = Fixture::new();
    let (d, _sent) = f.daemon();
    let r = launched_in(&f, &d).await;
    assert!(r.ok, "{r:?}");
    f.server.handle("thread/fork", |_, _| Err(WHY.into()));
    let r = d.fork(THREAD, Some("写し"), None, None).await;
    let error = format!("Codex のセッションをフォークできませんでした：{WHY}");
    let line = format!("could not fork Codex's thread {THREAD}");
    refused(&r, &error, &line, WHY, "thread/fork: … (code -32600)");
    f.server.handle("thread/resume", |_, _| Err(WHY.into()));
    let r = d.resume_codex("southridge-old", None).await;
    let line = "could not open Codex's thread southridge-old again";
    refused(&r, WHY, line, WHY, "thread/resume: … (code -32600)");
    assert_eq!(crate::util::kept_with("no seat for Southridge"), Vec::<String>::new());
}

#[tokio::test]
async fn why_codex_acp_does_not_start_a_session_has_what_was_asked_of_it_in_the_files_of_the_log() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    let (d, _sent) = f.daemon();
    d.refresh_codex().await;
    acp.world.lock().unwrap().logged_in = false;
    let r = launched_in(&f, &d).await;
    let login = crate::codex_acp::LOGIN;
    let line = "could not start a session of Codex over codex-acp";
    refused(&r, login, line, login, "session/new: … (code -32000)");
}

// A codex-acp that names its models only once a conversation is open is switched to the one asked for then.
#[tokio::test]
async fn why_codex_acp_does_not_switch_to_the_model_of_a_launch_has_its_code_in_the_files_of_the_log() {
    const WHY: &str = "no seat for Liberty";
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    codex_acp_on(&f);
    {
        let mut w = acp.world.lock().unwrap();
        w.without_options = true;
        w.refuse_config = Some(crate::acp_rpc::tests::internal_error(WHY));
    }
    let (d, _sent) = f.daemon();
    let cwd = f.folder.to_string_lossy().into_owned();
    let (kind, options) = (AgentKind::Codex, StartOptions::default());
    let r = d
        .launch_agent(
            kind,
            &cwd,
            None,
            None,
            Some("gpt-5.1-mini"),
            None,
            None,
            None,
            None,
            options,
        )
        .await;
    let why = "モデル「gpt-5.1-mini」に切り替えられませんでした：";
    refused(
        &r,
        &format!("Codex のセッションを起動できませんでした：{why}{WHY}"),
        "could not start a session of Codex over codex-acp",
        &format!("{why}{WHY}"),
        &format!("{why}session/set_config_option: … (code -32603)"),
    );
    assert_eq!(crate::util::kept_with("Liberty"), Vec::<String>::new());
}

// 4rtofl/Gasho.Daemon#651: from the message of the screen to Codex.
#[tokio::test]
async fn the_gassho_mode_asked_for_on_the_screen_reaches_codex_when_it_is_switched() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    let launch =
        json!({ "type": "session.launch", "requestId": "l", "cwd": f.folder, "agent": "codex", "gasshoMode": true });
    let r = ask(&d, &mut sent, &mut seen, serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let input =
        json!({ "type": "session.input", "requestId": "i", "sessionId": THREAD, "text": "一つめ", "gasshoMode": true });
    let r = ask(&d, &mut sent, &mut seen, serde_json::from_value(input).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let told = f.server.called("thread/inject_items");
    assert_eq!(told.len(), 1);
    assert_eq!(
        told[0]["items"][0]["content"][0]["text"],
        crate::gassho_mode::ON_RULE_KEPT
    );
}

// ---- the permissions (session.setPermissions; 4rtofl/Gasho.Epic#1842) ----

fn set_permissions(request_id: &str, session_id: &str, permission: &str) -> HubToDaemon {
    HubToDaemon::SessionSetPermissions {
        request_id: request_id.into(),
        session_id: session_id.into(),
        permission: permission.into(),
    }
}

#[tokio::test]
async fn a_screen_changes_the_permissions_of_codexs_sessions_over_either_agent_and_of_no_other() {
    let mut f = Fixture::new();
    let (acp, _) = with_codex_acp(&mut f);
    let (d, mut sent) = f.daemon();
    let mut seen = Vec::new();
    launched(&f, &d, &mut sent, &mut seen).await;
    assert_eq!(last_capabilities(&seen)["canSetPermissions"], true);
    codex_acp_on(&f);
    let folder = f.folder.to_string_lossy().into_owned();
    let r = ask(&d, &mut sent, &mut seen, launch_codex(&folder, "over-acp", None)).await;
    assert_eq!(r["ok"], true, "{r}");
    let over_acp = r["sessionId"].as_str().unwrap().to_string();

    let m = set_permissions("p1", THREAD, "full-access-ask");
    assert_eq!(ask(&d, &mut sent, &mut seen, m).await, json!({ "ok": true }));
    assert_eq!(
        f.server.called("thread/settings/update"),
        [
            json!({ "threadId": THREAD, "sandboxPolicy": { "type": "dangerFullAccess" }, "approvalPolicy": "on-request" })
        ]
    );
    let m = set_permissions("p2", &over_acp, "read-only");
    assert_eq!(ask(&d, &mut sent, &mut seen, m).await, json!({ "ok": true }));
    assert_eq!(acp.thread(&over_acp).unwrap().mode.as_deref(), Some("read-only"));
    d.emit_sessions();
    sent_now(&mut sent, &mut seen);
    let listed = last_sessions(&seen);
    for (id, permission, offers) in [(THREAD, "full-access-ask", 5), (over_acp.as_str(), "read-only", 3)] {
        let s = listed.iter().find(|s| s["sessionId"] == id).expect("listed");
        assert_eq!(s["permissions"]["current"], permission);
        assert_eq!(s["permissions"]["options"].as_array().unwrap().len(), offers);
    }

    // The ids are each agent's own.
    for (request_id, id, permission) in [("p3", THREAD, "agent"), ("p4", over_acp.as_str(), "full-access-ask")] {
        let r = ask(&d, &mut sent, &mut seen, set_permissions(request_id, id, permission)).await;
        assert_eq!(r, json!({ "ok": false, "error": NOT_OFFERED }));
    }
    // A session of Claude Code, and none.
    let claude = crate::daemon::new_session_for_tests("claude-1", &folder);
    d.state.lock().unwrap().tracked.insert("claude-1".into(), claude);
    for (request_id, id, why) in [
        ("p5", "claude-1", NOT_CODEX),
        ("p6", "no-such-session", "このセッションは見つかりません。"),
    ] {
        let r = ask(&d, &mut sent, &mut seen, set_permissions(request_id, id, "read-only")).await;
        assert_eq!(r, json!({ "ok": false, "error": why }));
    }
    assert_eq!(f.server.called("thread/settings/update").len(), 1);
    assert_eq!(acp.params("session/set_config_option").len(), 1);
}

#[tokio::test]
async fn through_the_control_socket_the_permissions_of_a_session_of_codex_are_not_changed() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon();
    launched(&f, &d, &mut sent, &mut Vec::new()).await;
    // Past what the socket lets through (control.rs: parse_request), too.
    let r = d
        .on_control(json!({ "op": "session.setPermissions", "sessionId": THREAD, "permission": "full-access" }))
        .await;
    assert_eq!(r, json!({ "ok": false, "error": "unknown op: session.setPermissions" }));
    let r = d
        .on_control(json!({ "op": "session.input", "sessionId": THREAD, "text": "x", "permission": "full-access" }))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    until("the turn", 5000, || f.server.called("turn/start").len() == 1).await;
    assert!(f.server.called("thread/settings/update").is_empty());
    let turn = &f.server.called("turn/start")[0];
    for key in ["sandboxPolicy", "approvalPolicy", "approvalsReviewer", "permission"] {
        assert_eq!(turn.get(key), None, "{key}");
    }
}
