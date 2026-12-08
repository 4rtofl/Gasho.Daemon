// A session of Codex as the Gasho server and the control socket use it, with a stand-in `codex` that starts a
// stand-in for its app-server.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    AgentDefault, AgentDefaults, AgentKind, EffortLevel, HubToDaemon, Int, PermissionDecision, SessionModel,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::codex_rpc::tests::{FakeAppServer, THREAD, until};
use crate::config::DaemonConfig;
use crate::daemon::Daemon;
use crate::launch::Launched;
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
}

impl Fixture {
    /// A `codex` that is logged in, and whose app-server is the stand-in.
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let server = FakeAppServer::start(tmp.path().join("s.sock"));
        let codex = tmp.path().join("codex");
        std::fs::write(
            &codex,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) echo 'codex-cli 0.170.0';;\nlogin) echo 'Logged in using ChatGPT' >&2;;\napp-server) echo '{}';;\nesac\n",
                json!({ "status": "started", "socketPath": server.socket })
            ),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let folder = tmp.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        Fixture { tmp, server, folder }
    }

    fn daemon(&self) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        let dir = self.tmp.path();
        let cfg = DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("claude-dir"),
            claude_bin: dir.join("no-claude").to_string_lossy().into_owned(),
            codex_bin: dir.join("codex").to_string_lossy().into_owned(),
            poll_interval_ms: 60_000,
            state_dir: dir.to_path_buf(),
            plugin_data_dir: dir.join("plugin-data"),
            plugin_cache_dir: dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: dir.join("attachments"),
            claude_tmp_dir: dir.join("claude-tmp"),
            hibernate_after_ms: None,
        };
        let launched = Launched::new(
            Arc::new(NoTerminals),
            dir.join("managed.json"),
            "/x/gasho-terminal-host".into(),
            None,
        );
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
            model: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(f.server.called("thread/start")[0], json!({ "cwd": folder }));
    assert_eq!(
        f.server.called("thread/name/set")[0],
        json!({ "threadId": THREAD, "name": "調査" })
    );
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == THREAD).expect("listed");
    assert_eq!(s["agent"], "codex");
    assert_eq!(s["managed"], true);
    assert_eq!(s["name"], "調査");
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
            model: Some(SessionModel::Opus),
            effort: None,
            ultracode: None,
            agent_model: None,
            agent_effort: None,
            files: None,
            via: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "queued": false, "unapplied": ["model"] }));
    assert_eq!(f.server.called("turn/start")[0]["input"][0]["text"], "こんにちは");

    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "page".into(),
        session_id: THREAD.into(),
        before: None,
        limit: Int(80),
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

    // What only Claude Code's sessions do.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionFork {
            request_id: "fork".into(),
            session_id: THREAD.into(),
            name: None,
        },
    )
    .await;
    assert_eq!(r["error"], "Codex のセッションは、Gasho からはフォークできません。");
    // Nor through the control socket; and Codex's sessions are no sessions to hibernate, bring back or open again
    // (#5): they are not among those Gasho keeps in managed.json.
    assert_eq!(
        d.fork(THREAD, None, None).await.error.as_deref(),
        Some("Codex のセッションは、Gasho からはフォークできません。")
    );
    assert!(!d.wake_asked(THREAD).ok);
    assert!(!d.managed().has(THREAD));
    assert!(d.hibernated_ids().is_empty());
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
    assert_eq!(r, json!({ "ok": true, "skills": [] }));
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
        (json!([]), None)
    );

    until("the models", 5000, || {
        sent_now(&mut sent, &mut seen);
        codex_told(&seen).is_some_and(|c| c.get("models").is_some())
    })
    .await;
    let codex = codex_told(&seen).unwrap();
    assert_eq!(codex["operations"], json!(["model", "effort"]));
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
        agent_model: agent_model.map(String::from),
        agent_effort: Some("high".into()),
        files: None,
        via: None,
    };
    let r = ask(&d, &mut sent, &mut seen, input("unknown", Some("gpt-z"), None)).await;
    assert_eq!(r["error"], "このモデルは、この working server の Codex にありません。");
    // What only Claude Code switches is still left as it is.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        input("switch", Some("gpt-a"), Some(SessionModel::Opus)),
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
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": THREAD }));
    assert_eq!(
        f.server.called("thread/start"),
        [
            json!({ "cwd": folder }),
            json!({ "cwd": folder, "config": { "model_reasoning_effort": "high" } }),
            json!({ "cwd": folder }),
        ]
    );
    assert_eq!(f.server.called("config/read").len(), 2);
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
    let b = json!({ "cwd": folder, "model": "gpt-b", "config": { "model_reasoning_effort": "max" } });
    assert_eq!(
        f.server.called("thread/start"),
        [
            b.clone(),
            b,
            json!({ "cwd": folder, "model": "gpt-b", "config": { "model_reasoning_effort": "low" } }),
            json!({ "cwd": folder }),
            json!({ "cwd": folder }),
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
