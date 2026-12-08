// A session of Codex as the Gasho server and the control socket use it, with a stand-in `codex` that starts a
// stand-in for its app-server.
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{AgentKind, EffortLevel, HubToDaemon, Int, PermissionDecision, SessionModel, SessionParent};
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
            Some(dir.join("claude-plugin")),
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
    // With the rule, which points to the skill of the plugin the daemon starts Claude Code with.
    let rule = crate::session_args::codex_instructions(Some(&f.tmp.path().join("claude-plugin")));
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
            model: Some(SessionModel::Opus),
            effort: None,
            ultracode: None,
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
    // Nor through the control socket. Codex's sessions hibernate and come back as threads of the app-server
    // (codex_sessions.rs), not as those Gasho keeps in managed.json.
    assert_eq!(
        d.fork(THREAD, None, None).await.error.as_deref(),
        Some("Codex のセッションは、Gasho からはフォークできません。")
    );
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
    let rule = crate::session_args::codex_instructions(Some(&f.tmp.path().join("claude-plugin")));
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
