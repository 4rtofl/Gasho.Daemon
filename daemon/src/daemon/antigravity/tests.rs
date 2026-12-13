// A session of Antigravity as the Gasho server and the control socket use it, against the stand-in for `agy acp`
// (acp_rpc/tests.rs): never the real agy. Finding agy is tried with a stand-in `agy` script.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{AgentDefault, AgentDefaults, AgentInfo, AgentKind, AgentStatus, HubToDaemon, PermissionDecision};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::TEST_AGY;
use crate::acp_rpc::tests::{FakeAgy, until};
use crate::config::DaemonConfig;
use crate::daemon::Daemon;
use crate::launch::Launched;
use crate::screen::Screen;
use crate::terminal::{BoxFuture, HostHello, SessionTerminal, TerminalStart};

/// No terminal: a session of Antigravity has none.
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
    agy: FakeAgy,
    bin: String,
    folder: String,
}

impl Fixture {
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let agy = FakeAgy::new();
        let bin = format!("fake-agy:{}", crate::managed::random_uuid());
        TEST_AGY.lock().unwrap().push((bin.clone(), agy.clone()));
        let folder = tmp.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        Fixture { tmp, agy, bin, folder }
    }

    /// A daemon whose agy is the stand-in, found as `status`.
    fn daemon(&self, status: Option<AgentStatus>) -> (Arc<Daemon>, UnboundedReceiver<String>) {
        self.daemon_of(&self.bin, status)
    }

    fn daemon_of(&self, bin: &str, status: Option<AgentStatus>) -> (Arc<Daemon>, UnboundedReceiver<String>) {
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
            codex_bin: dir.join("no-codex").to_string_lossy().into_owned(),
            agy_bin: bin.into(),
            agy_hooks_file: dir.join("agy-hooks.json"),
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
        // Gasho's hook is in agy's hooks file already, as after the first launch (see a_launch_puts_gashos_hook_…).
        crate::agy_hooks::install(&cfg.agy_hooks_file, &super::agy_hook_program(), false).unwrap();
        let launched = Launched::new(
            Arc::new(NoTerminals),
            dir.join("managed.json"),
            "/x/gasho-terminal-host".into(),
            Some(dir.join("claude-plugin")),
        );
        let (hub, sent) = crate::hub_client::connected();
        let d = Daemon::new(cfg, launched, hub);
        {
            let mut s = d.state.lock().unwrap();
            s.refreshed = true;
            s.antigravity = status.map(|status| AgentInfo {
                status,
                version: Some("1.5.25".into()),
                can_launch: None,
                operations: None,
                models: None,
            });
        }
        (d, sent)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        TEST_AGY.lock().unwrap().retain(|(b, _)| *b != self.bin);
    }
}

fn sent_now(sent: &mut UnboundedReceiver<String>, into: &mut Vec<Value>) {
    while let Ok(m) = sent.try_recv() {
        into.push(serde_json::from_str(&m).unwrap());
    }
}

/// Sends `m` and waits for the command.result of `request_id`.
async fn ask(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, seen: &mut Vec<Value>, m: HubToDaemon) -> Value {
    // Read off the message as it is: one with a value this version does not know cannot be written again.
    let request_id = match &m {
        HubToDaemon::SessionInput { request_id, .. } => json!(request_id),
        m => serde_json::to_value(m).unwrap()["requestId"].clone(),
    };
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
async fn gasho_daemon_session_launch_agent_antigravity_starts_a_session_that_is_listed_and_typed_into() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity", "effort": "low", "launchedBy": "nobody" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["sessionId"].as_str().unwrap().to_string();
    // With the rule, pointing to the skill of the plugin Claude Code's sessions get.
    let rule = crate::session_args::antigravity_instructions(
        Some(&f.tmp.path().join("claude-plugin")),
        false,
        Default::default(),
    );
    assert_eq!(f.agy.conversation(&id).unwrap().append, Some(rule));
    assert_eq!(f.agy.conversation(&id).unwrap().level, "low");
    let listed = d.control_sessions();
    let s = listed.iter().find(|s| s["sessionId"] == json!(id)).unwrap();
    assert_eq!(s["agent"], json!("antigravity"));
    assert_eq!(s["cwd"], json!(f.folder));

    // `gasho-daemon session send`.
    let r = d
        .on_control(json!({ "op": "session.input", "sessionId": id, "text": "やあ" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    until(|| f.agy.conversation(&id).unwrap().said.len() == 2).await;
    assert_eq!(d.parent_at(&id).map(|p| p.cwd), Some(f.folder.clone()));
}

#[tokio::test]
async fn a_launch_puts_gashos_hook_into_agys_hooks_file_once_unless_it_was_taken_out() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let file = f.tmp.path().join("agy-hooks.json");
    let launch = || d.on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }));
    // Not there: put in, keeping the person's own hooks, and said once.
    std::fs::write(&file, r#"{"mine": {"PreToolUse": []}}"#).unwrap();
    let r = launch().await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(r["warning"].as_str().unwrap().contains("Antigravity の hook を"), "{r}");
    let hooks: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(hooks["gasho"], crate::agy_hooks::hook_entry(&super::agy_hook_program()));
    assert_eq!(hooks["mine"], json!({ "PreToolUse": [] }));
    let r = launch().await;
    assert_eq!(r.get("warning"), None, "{r}");
    // Taken out with `antigravity-hooks uninstall`: not put back, and each launch says so.
    crate::agy_hooks::uninstall(&file).unwrap();
    std::fs::write(f.tmp.path().join(crate::agy_hooks::OFF_FILE), "").unwrap();
    let r = launch().await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert!(r["warning"].as_str().unwrap().contains("hook を外している"), "{r}");
    let hooks: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(hooks.get("gasho"), None);
}

#[tokio::test]
async fn a_session_of_antigravity_is_started_answered_and_removed_as_from_gashos_screen() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    d.emit_capabilities();
    sent_now(&mut sent, &mut seen);
    let caps = seen.iter().find(|m| m["type"] == "capabilities").cloned();
    // No Gasho server connected in this test: what it is told is read directly.
    if let Some(c) = caps {
        assert_eq!(
            c["agents"]["antigravity"],
            json!({ "status": "available", "version": "1.5.25", "canLaunch": true, "operations": ["effort", "files", "skills"] })
        );
    }
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: "launch".into(),
            cwd: f.folder.clone(),
            name: Some("調査".into()),
            trust: None,
            agent: Some(AgentKind::Antigravity),
            effort: None,
            model: Some(serde_json::from_value(json!("opus")).unwrap()),
            profile: None,
            account: None,
        },
    )
    .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    // A model of Claude Code's is not Antigravity's: left, as Codex leaves it.
    assert_eq!(r.get("warning"), None, "{r}");
    let id = r["sessionId"].as_str().unwrap().to_string();
    let listed = last_sessions(&seen);
    let s = listed.iter().find(|s| s["sessionId"] == json!(id)).expect("listed");
    assert_eq!(s["agent"], "antigravity");
    assert_eq!(s["name"], "調査");

    // An input with a model of Claude Code's: sent, the model said to be left.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        serde_json::from_value(json!({ "type": "session.input", "requestId": "in", "sessionId": id, "text": "権限を試す", "model": "opus", "effort": "ultra" }))
            .unwrap(),
    )
    .await;
    assert_eq!(r, json!({ "ok": true, "unapplied": ["model", "effort"] }));
    let p = {
        let mut p = None;
        until(|| {
            p = d.antigravity.sessions()[0]
                .permission_requests
                .as_ref()
                .map(|r| r[0].id.clone());
            p.is_some()
        })
        .await;
        p.unwrap()
    };
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::PermissionAnswer {
            request_id: "answer".into(),
            session_id: id.clone(),
            permission_id: p,
            decision: PermissionDecision::Allow,
            answers: None,
            message: None,
            mode: None,
        },
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));
    until(|| {
        sent_now(&mut sent, &mut seen);
        seen.iter()
            .any(|m| m["type"] == "hook" && m["event"]["event"] == "Stop")
    })
    .await;
    let page = ask_page(&d, &mut sent, &mut seen, &id).await;
    assert!(
        page.iter().any(|e| e["blocks"][0]["text"] == "許可を受けました"),
        "{page:?}"
    );

    // Not forked, no tasks in the background.
    let r = d.fork(&id, None, None, None).await;
    assert_eq!(
        r.error.as_deref(),
        Some("Antigravity のセッションは、フォークできません。")
    );

    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionRename {
            request_id: "rename".into(),
            session_id: id.clone(),
            name: "名前".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(d.antigravity.sessions()[0].name.as_deref(), Some("名前"));

    let r = d.remove(&id).await;
    assert!(r.ok);
    assert!(!d.antigravity.has(&id));
    assert_eq!(f.agy.received("session/close").len(), 1);
}

async fn ask_page(
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    seen: &mut Vec<Value>,
    id: &str,
) -> Vec<Value> {
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "page".into(),
        session_id: id.into(),
        before: None,
        limit: gasho_protocol::Int(100),
        turns: None,
    });
    sent_now(sent, seen);
    seen.iter()
        .rev()
        .find(|m| m["type"] == "transcript.page" && m["requestId"] == "page")
        .map(|m| m["entries"].as_array().unwrap().clone())
        .unwrap_or_default()
}

#[tokio::test]
async fn without_agy_or_its_login_a_launch_says_why_and_how_to_mend_it_and_claude_code_is_not_started() {
    let f = Fixture::new();
    // Not installed: the stand-in's name is no command, so looking for it again finds nothing.
    let (d, _) = f.daemon(None);
    let r = d
        .launch(
            &f.folder,
            None,
            false,
            Some(AgentKind::Antigravity),
            false,
            None,
            None,
            None,
        )
        .await;
    assert!(r.error.as_deref().unwrap().contains("agy）が入っていません"), "{r:?}");

    // Not logged in: looked for again, it still is not (`agy models` exits with 1).
    let script = f.tmp.path().join("agy");
    std::fs::write(
        &script,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 1.5.25;;\n*) exit 1;;\nesac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (d, _) = f.daemon_of(&script.to_string_lossy(), Some(AgentStatus::LoginRequired));
    let r = d
        .launch(
            &f.folder,
            None,
            false,
            Some(AgentKind::Antigravity),
            false,
            None,
            None,
            None,
        )
        .await;
    assert_eq!(r.error.as_deref(), Some(crate::antigravity::LOGIN));

    // Found logged in, but agy says otherwise: said so, and told the Gasho server.
    f.agy.world.lock().unwrap().logged_in = false;
    let (d, _) = f.daemon(Some(AgentStatus::Available));
    let r = d
        .launch(
            &f.folder,
            None,
            false,
            Some(AgentKind::Antigravity),
            false,
            None,
            None,
            None,
        )
        .await;
    assert_eq!(r.error.as_deref(), Some(crate::antigravity::LOGIN));
    assert_eq!(
        d.state.lock().unwrap().antigravity.as_ref().map(|a| a.status),
        Some(AgentStatus::LoginRequired)
    );

    // An agent this version does not know.
    let r = d
        .launch(
            &f.folder,
            None,
            false,
            Some(AgentKind::Unrecognized),
            false,
            None,
            None,
            None,
        )
        .await;
    assert!(r.error.unwrap().contains("そのエージェントを起動できません"));
    assert!(d.managed().all().next().is_none());
}

#[tokio::test]
async fn agy_is_found_by_its_version_and_its_login_by_the_exit_code_of_agy_models() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("agy");
    let logged_in = tmp.path().join("logged-in");
    let models = tmp.path().join("models-runs");
    let version = tmp.path().join("version");
    std::fs::write(&version, "1.5.25\n").unwrap();
    // agy updates itself while it runs agy models.
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) cat '{v}';;\nmodels) echo 1.5.26 > '{v}'; echo run >> '{}'; [ -e '{}' ] || {{ echo 'Error: Please sign in to view available models.' >&2; exit 1; }}; printf 'gemini-4-hydrogen\\tGemini 4 Hydrogen\\n';;\n*) exit 2;;\nesac\n",
            models.display(),
            logged_in.display(),
            v = version.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let bin = bin.to_string_lossy().into_owned();
    let runs = || std::fs::read_to_string(&models).map(|t| t.lines().count()).unwrap_or(0);

    let found = crate::machine::detect_antigravity(&bin, None, false).await.unwrap();
    assert_eq!(
        (found.status, found.version.as_deref()),
        (AgentStatus::LoginRequired, Some("1.5.26"))
    );
    std::fs::write(&logged_in, "").unwrap();
    let found = crate::machine::detect_antigravity(&bin, Some(&found), false)
        .await
        .unwrap();
    assert_eq!(found.status, AgentStatus::Available);
    assert_eq!(runs(), 2);
    // Logged in, the same version: agy models is not run again, unless asked.
    let again = crate::machine::detect_antigravity(&bin, Some(&found), false)
        .await
        .unwrap();
    assert_eq!(again.status, AgentStatus::Available);
    assert_eq!(runs(), 2);
    crate::machine::detect_antigravity(&bin, Some(&found), true)
        .await
        .unwrap();
    assert_eq!(runs(), 3);
    assert!(
        crate::machine::detect_antigravity(&tmp.path().join("none").to_string_lossy(), None, false)
            .await
            .is_none()
    );
    assert!(!Path::new(&tmp.path().join("none")).exists());
}

/// The agents of the last capabilities that told Antigravity, once one did.
fn antigravity_told(seen: &[Value]) -> Option<Value> {
    seen.iter()
        .rev()
        .find(|m| m["type"] == "capabilities" && m["agents"]["antigravity"].is_object())
        .map(|m| m["agents"]["antigravity"].clone())
}

#[tokio::test]
async fn once_a_session_of_agy_has_run_its_models_are_listed_its_defaults_taken_and_its_sessions_switch_the_model() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    // The defaults of the Gasho server, for the screen's launches and the control socket's alike.
    d.on_hub_message(HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            antigravity: Some(AgentDefault {
                model: Some("claude-sonnet-5-5".into()),
                effort: Some("medium".into()),
            }),
            claude: None,
            codex: None,
        },
    });
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }))
        .await;
    assert_eq!(r, json!({ "ok": true, "sessionId": r["sessionId"] }));
    let id = r["sessionId"].as_str().unwrap().to_string();
    let c = f.agy.conversation(&id).unwrap();
    assert_eq!((c.model.as_str(), c.level.as_str()), ("claude-sonnet-5-5", "medium"));

    until(|| {
        sent_now(&mut sent, &mut seen);
        antigravity_told(&seen).is_some_and(|a| a.get("models").is_some())
    })
    .await;
    let agy = antigravity_told(&seen).unwrap();
    assert_eq!(agy["operations"], json!(["model", "effort", "files", "skills"]));
    let models = agy["models"].as_array().unwrap();
    assert_eq!(models.len(), 8);
    assert_eq!(
        models[0],
        json!({ "id": "gemini-4-neon", "name": "Gemini 4 Neon", "efforts": ["low", "medium", "high", "xhigh"], "defaultEffort": "high" })
    );
    assert!(models.contains(
        &json!({ "id": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5", "efforts": ["low", "medium", "high"] })
    ));

    let input = |rid: &str, model: Option<&str>, effort: Option<&str>| HubToDaemon::SessionInput {
        request_id: rid.into(),
        session_id: id.clone(),
        text: "続けて".into(),
        model: None,
        effort: None,
        ultracode: None,
        agent_model: model.map(String::from),
        agent_effort: effort.map(String::from),
        files: None,
        via: None,
    };
    let r = ask(&d, &mut sent, &mut seen, input("unknown", Some("gpt-z"), None)).await;
    assert_eq!(
        r["error"],
        "このモデルは、この working server の Antigravity にありません。"
    );
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        input("switch", Some("gemini-4-neon"), Some("xhigh")),
    )
    .await;
    assert_eq!(r, json!({ "ok": true }));
    let c = f.agy.conversation(&id).unwrap();
    assert_eq!((c.model.as_str(), c.level.as_str()), ("gemini-4-neon", "xhigh"));
    until(|| {
        sent_now(&mut sent, &mut seen);
        last_sessions(&seen)
            .iter()
            .any(|s| s["sessionId"] == json!(id) && s["model"] == "gemini-4-neon" && s["agentEffort"] == "xhigh")
    })
    .await;
}

/// A session.launch of the Gasho server of a chat of Antigravity in `cwd`.
fn chat_launch(request_id: &str, cwd: &str) -> HubToDaemon {
    serde_json::from_value(json!({
        "type": "session.launch", "requestId": request_id, "cwd": cwd, "agent": "antigravity", "profile": "chat",
    }))
    .unwrap()
}

#[tokio::test]
async fn a_chat_of_antigravity_starts_only_while_just_chat_pickers_is_enabled_which_its_operations_say() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    d.emit_capabilities();
    sent_now(&mut sent, &mut seen);
    assert_eq!(
        antigravity_told(&seen).unwrap()["operations"],
        json!(["effort", "files", "skills"])
    );

    // Not enabled: refused as before, and nothing is started or written.
    let r = ask(&d, &mut sent, &mut seen, chat_launch("off", &f.folder)).await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert_eq!(r["error"], json!(super::AGY_NO_CHAT));
    assert_eq!(f.agy.world.lock().unwrap().started, 0);
    assert!(!Path::new(&f.folder).join(".agents").exists());

    // Enabled: the operations say chat, and a chat starts.
    d.on_beta(vec![crate::daemon::beta::JUST_CHAT_PICKERS.into()]);
    sent_now(&mut sent, &mut seen);
    assert_eq!(
        antigravity_told(&seen).unwrap()["operations"],
        json!(["effort", "files", "skills", "chat"])
    );
    let r = ask(&d, &mut sent, &mut seen, chat_launch("on", &f.folder)).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["sessionId"].as_str().unwrap().to_string();
    let (cwd, args) = f.agy.world.lock().unwrap().starts.last().unwrap().clone();
    assert_eq!(cwd, f.folder);
    assert_eq!(args, crate::chat::agy_chat_args());
    // Its agent and its hook are in its folder, before agy starts.
    let folder = Path::new(&f.folder).join(".agents");
    let agent = std::fs::read_to_string(folder.join("agents").join("gasho-chat.md")).unwrap();
    assert_eq!(agent, crate::chat::agy_chat_agent());
    let hooks: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(hooks, crate::chat::agy_chat_hooks(&super::agy_hook_program()));
    assert_eq!(f.agy.conversation(&id).unwrap().append, None);
    until(|| {
        sent_now(&mut sent, &mut seen);
        last_sessions(&seen)
            .iter()
            .any(|s| s["sessionId"] == json!(id) && s["profile"] == json!("chat"))
    })
    .await;

    // The folder is a chat's from now on: a session started there without the profile is a chat too.
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(
        f.agy.world.lock().unwrap().starts.last().unwrap().1,
        crate::chat::agy_chat_args()
    );

    // Turned off again: a chat already started goes on as one, and no new one starts.
    d.on_beta(vec![]);
    sent_now(&mut sent, &mut seen);
    assert_eq!(
        antigravity_told(&seen).unwrap()["operations"],
        json!(["model", "effort", "files", "skills"])
    );
    let r = ask(&d, &mut sent, &mut seen, chat_launch("off-again", &f.folder)).await;
    assert_eq!(r["error"], json!(super::AGY_NO_CHAT));
}
