// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A session of Antigravity as the Gasho server and the control socket use it, against the stand-in for `agy acp`
// (acp_rpc/tests.rs): never the real agy. Finding agy is tried with a stand-in `agy` script.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use gasho_protocol::{
    AgentDefault, AgentDefaults, AgentInfo, AgentKind, AgentStatus, HubToDaemon, PermissionDecision, SessionStatus,
    SwitchField,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::TEST_AGY;
use crate::acp_rpc::tests::{FakeAgy, internal_error, until};
use crate::config::DaemonConfig;
use crate::daemon::Daemon;
use crate::launch::{InputFrom, Launched, Switches};
use crate::mcp::StartOptions;
use crate::orchestration::access::Access;
use crate::orchestration::tests::{went, went_without};
use crate::screen::Screen;
use crate::terminal::{BoxFuture, HostHello, SessionTerminal, TerminalStart};

mod carried;
mod elsewhere;
mod failed;
mod handoff;
mod subtask;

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
    /// The daemon's qwen_bin: none by default (with_qwen makes one).
    qwen: String,
    /// The program of Gasho's MCP server: none by default.
    mcp_program: Option<PathBuf>,
    folder: String,
}

impl Fixture {
    /// With the setting acp-relay off: agy runs as gasho-daemon's child.
    fn new() -> Fixture {
        let f = Fixture::with_nothing_set();
        crate::settings::set(f.tmp.path(), crate::settings::ACP_RELAY, false).unwrap();
        f
    }

    fn with_nothing_set() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let agy = FakeAgy::new();
        let bin = format!("fake-agy:{}", crate::managed::random_uuid());
        TEST_AGY.lock().unwrap().push((bin.clone(), agy.clone()));
        let folder = tmp.path().join("work");
        std::fs::create_dir(&folder).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        Fixture {
            tmp,
            agy,
            bin,
            qwen: "/nonexistent/gasho-test-qwen".into(),
            mcp_program: None,
            folder,
        }
    }

    /// Qwen Code too: found by a stand-in `qwen`, whose `--acp` is the stand-in for agy.
    fn with_qwen() -> Fixture {
        let mut f = Fixture::new();
        let qwen = f.tmp.path().join("qwen");
        crate::util::write_program(&qwen, "#!/bin/sh\necho 0.20.1\n");
        f.qwen = qwen.to_string_lossy().into_owned();
        TEST_AGY.lock().unwrap().push((f.qwen.clone(), f.agy.clone()));
        f
    }

    /// The relays that run for agy.
    fn relays(&self) -> Vec<String> {
        crate::acp_relay::tests::fake_relays(&self.tmp.path().join("acp-relays").join("antigravity"), &self.agy).names()
    }

    /// gasho-daemon ends, and starts again with what it kept.
    async fn restart(&self, d: Arc<Daemon>) -> Arc<Daemon> {
        d.exit().await;
        drop(d);
        let (d, _sent) = self.daemon(Some(AgentStatus::Available));
        d.antigravity.load().await;
        d
    }

    /// A session of agy started in the folder.
    async fn launch(&self, d: &Arc<Daemon>) -> String {
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": self.folder, "agent": "antigravity" }))
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        r["sessionId"].as_str().unwrap().to_string()
    }

    /// Sends `text` to the session, and waits until agy has it.
    async fn send(&self, d: &Arc<Daemon>, id: &str, text: &str) {
        let r = d
            .on_control(json!({ "op": "session.input", "sessionId": id, "text": text }))
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        until(|| {
            self.agy
                .conversation(id)
                .is_some_and(|c| c.said.iter().any(|(r, t)| *r == "user" && t == text))
        })
        .await;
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
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("claude-dir"),
            claude_bin: dir.join("no-claude").to_string_lossy().into_owned(),
            codex_bin: dir.join("no-codex").to_string_lossy().into_owned(),
            agy_bin: bin.into(),
            qwen_bin: self.qwen.clone(),
            codex_acp_bin: "/nonexistent/gasho-test-codex-acp".into(),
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
        // Gasho's hook is in agy's hooks file already, as after the first launch (see a_launch_puts_gashos_hook_…).
        crate::agy_hooks::install(&cfg.agy_hooks_file, &super::agy_hook_program(), false).unwrap();
        let mut launched = Launched::new(
            Arc::new(NoTerminals),
            dir.join("managed.json"),
            "/x/gasho-terminal-host".into(),
            Some(dir.join("claude-plugin")),
        );
        launched.mcp_program.clone_from(&self.mcp_program);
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
        let m = json!({ "type": "orchestration.settings", "settings": { "roles": roles() } });
        d.on_hub_message(serde_json::from_value(m).unwrap());
        (d, sent)
    }
}

/// The candidates of the roles that the tests here give work to, whichever Gasho has for them.
fn roles() -> Value {
    let role = |name: &str, models: [&str; 2]| {
        let candidates = models.map(|m| json!({ "agent": "antigravity", "model": m }));
        json!({ "name": name, "candidates": candidates })
    };
    json!([
        role("コード調査", [CARBON, NEON]),
        role("設計", [NEON, CARBON]),
        role("実装", [CARBON, NEON]),
    ])
}

impl Drop for Fixture {
    fn drop(&mut self) {
        TEST_AGY
            .lock()
            .unwrap()
            .retain(|(b, _)| *b != self.bin && *b != self.qwen);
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
    let rule =
        crate::session_args::antigravity_instructions(Some(&f.tmp.path().join("claude-plugin")), Default::default());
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

/// What `gasho-daemon session list --json` says the only session waits for.
fn listed_asks(d: &Arc<Daemon>) -> Option<Value> {
    d.control_sessions()[0].get("asks").cloned()
}

// 4rtofl/Gasho.Epic#2066
#[tokio::test]
async fn session_list_has_what_a_session_of_antigravity_asks_and_session_answer_says_it_is_for_claude_code_only() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    assert_eq!(listed_asks(&d), None);
    f.send(&d, &id, "質問がある").await;
    until(|| listed_asks(&d).is_some()).await;
    let question =
        json!({ "question": "A と B のどちらで進めますか？", "options": [{ "label": "A" }, { "label": "B" }] });
    assert_eq!(
        listed_asks(&d),
        Some(json!([{ "kind": "question", "summary": "The agent has a question.", "questions": [question] }]))
    );
    let r = d.on_control(json!({ "op": "session.answer", "sessionId": id })).await;
    assert_eq!(r["ok"], json!(false));
    let why = r["error"].as_str().unwrap();
    assert!(why.contains("Claude Code のセッションだけ"), "{why}");
    assert!(why.contains("gasho-daemon session list --json"), "{why}");
    let asked = d.antigravity.sessions()[0].permission_requests.clone().unwrap();
    assert_eq!(
        d.antigravity.answer(&id, &asked[0].id, PermissionDecision::Deny, None),
        None
    );
    assert_eq!(listed_asks(&d), None);

    until(|| d.antigravity.sessions()[0].status == SessionStatus::Idle).await;
    f.send(&d, &id, "権限が要ること").await;
    until(|| listed_asks(&d).is_some()).await;
    assert_eq!(
        listed_asks(&d),
        Some(json!([{ "kind": "permission", "summary": "touch x.txt", "toolName": "run_command" }]))
    );
}

/// Qwen Code asks its questions as the permission to use its tool for them (0.30.0): on the screens it is one.
#[tokio::test]
async fn session_list_has_a_question_of_qwen_code_as_a_question_and_a_permission_as_a_permission() {
    let f = Fixture::with_qwen();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "qwen" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let id = r["sessionId"].as_str().unwrap();
    assert_eq!(listed_asks(&d), None);
    let ask = |call: &str, title: &str, input: Value, meta: Value| {
        let options = json!([
            { "optionId": "proceed_once", "name": "Submit", "kind": "allow_once" },
            { "optionId": "cancel", "name": "Cancel", "kind": "reject_once" },
        ]);
        let call_of = json!({ "toolCallId": call, "status": "pending", "title": title, "kind": "other", "content": [],
            "locations": [], "rawInput": input, "_meta": meta });
        let params = json!({ "sessionId": id, "toolCall": call_of, "options": options });
        f.agy.ask(call, "session/request_permission", params);
    };
    let questions = json!([{ "question": "どの案で進めますか？", "header": "案",
        "options": [{ "label": "A 案", "description": "速い" }, { "label": "B 案", "description": "確か" }] }]);
    ask(
        "question",
        "Ask user 1 question",
        json!({ "questions": questions }),
        json!({ "toolName": "ask_user_question", "qwenInteractionKind": "user_question", "qwenQuestions": questions }),
    );
    until(|| listed_asks(&d).is_some()).await;
    assert_eq!(
        listed_asks(&d),
        Some(json!([{ "kind": "question", "summary": "Ask user 1 question", "questions": questions }]))
    );
    let asked = d.qwen.sessions()[0].permission_requests.clone().unwrap();
    assert_eq!(d.qwen.answer(id, &asked[0].id, PermissionDecision::Deny, None), None);
    assert_eq!(listed_asks(&d), None);

    // Another tool's input may have questions too.
    ask(
        "permission",
        "survey (forms MCP Server)",
        json!({ "questions": questions }),
        json!({ "toolName": "mcp__forms__survey" }),
    );
    until(|| listed_asks(&d).is_some()).await;
    let name = "survey (forms MCP Server)";
    assert_eq!(
        listed_asks(&d),
        Some(json!([{ "kind": "permission", "summary": name, "toolName": name }]))
    );
}

#[tokio::test]
async fn what_was_said_with_antigravity_is_read_whole_without_thinking_and_commands() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }))
        .await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    assert!(d.said_in(&id, 50).await.unwrap().is_empty());
    // As long as an input may be, nearly.
    let long = "あ".repeat(19_000);
    for (n, text) in [long.as_str(), "やあ"].into_iter().enumerate() {
        let r = d
            .on_control(json!({ "op": "session.input", "sessionId": id, "text": text }))
            .await;
        assert_eq!(r["ok"], json!(true), "{r}");
        let mut said = Vec::new();
        for _ in 0..200 {
            said = d.said_in(&id, 50).await.unwrap();
            if said.len() == 2 * (n + 1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let roles: Vec<&str> = said.iter().map(|m| m.role.as_str()).collect();
        assert_eq!(roles, ["user", "assistant"].repeat(n + 1));
        assert_eq!(said[2 * n].text, text);
        assert!(said[2 * n].at.is_some() && said[2 * n].id.is_some());
        assert!(!said[2 * n + 1].text.contains("Thinking"), "{}", said[2 * n + 1].text);
    }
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
            json!({ "status": "available", "version": "1.5.25", "canLaunch": true, "operations": ["effort", "files", "skills", "simplify", "gasshoMode", "plan", "goal", "orchestration", "chat"] })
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
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    // An alias of Claude Code's names no model of Antigravity's: left, as before (a plugin may send one with any agent).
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
    crate::util::write_program(
        &script,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 1.5.25;;\n*) exit 1;;\nesac\n",
    );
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
    crate::util::write_program(
        &bin,
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) cat '{v}';;\nmodels) echo 1.5.26 > '{v}'; echo run >> '{}'; [ -e '{}' ] || {{ echo 'Error: Please sign in to view available models.' >&2; exit 1; }}; printf 'gemini-4-hydrogen\\tGemini 4 Hydrogen\\n';;\n*) exit 2;;\nesac\n",
            models.display(),
            logged_in.display(),
            v = version.display()
        ),
    );
    let bin = bin.to_string_lossy().into_owned();
    let runs = || std::fs::read_to_string(&models).map(|t| t.lines().count()).unwrap_or(0);

    let found = crate::machine::detect_antigravity(&bin, &[], None, false)
        .await
        .unwrap();
    assert_eq!(
        (found.status, found.version.as_deref()),
        (AgentStatus::LoginRequired, Some("1.5.26"))
    );
    std::fs::write(&logged_in, "").unwrap();
    let found = crate::machine::detect_antigravity(&bin, &[], Some(&found), false)
        .await
        .unwrap();
    assert_eq!(found.status, AgentStatus::Available);
    assert_eq!(runs(), 2);
    // Logged in, the same version: agy models is not run again, unless asked.
    let again = crate::machine::detect_antigravity(&bin, &[], Some(&found), false)
        .await
        .unwrap();
    assert_eq!(again.status, AgentStatus::Available);
    assert_eq!(runs(), 2);
    crate::machine::detect_antigravity(&bin, &[], Some(&found), true)
        .await
        .unwrap();
    assert_eq!(runs(), 3);
    assert!(
        crate::machine::detect_antigravity(&tmp.path().join("none").to_string_lossy(), &[], None, false)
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
            qwen: None,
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
    assert_eq!(
        agy["operations"],
        json!([
            "model",
            "effort",
            "files",
            "skills",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration",
            "chat"
        ])
    );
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
        fast: None,
        agent_model: model.map(String::from),
        agent_effort: effort.map(String::from),
        files: None,
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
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
    // Fast mode is Claude Code's: the text goes, the switch is said to be left.
    let mut fast = input("fast", None, None);
    if let HubToDaemon::SessionInput { fast: f, .. } = &mut fast {
        *f = Some(true);
    }
    let r = ask(&d, &mut sent, &mut seen, fast).await;
    assert_eq!(r["unapplied"], json!(["fast"]));
    until(|| {
        sent_now(&mut sent, &mut seen);
        last_sessions(&seen)
            .iter()
            .any(|s| s["sessionId"] == json!(id) && s["model"] == "gemini-4-neon" && s["agentEffort"] == "xhigh")
    })
    .await;
}

// 4rtofl/Gasho.Daemon#499: the model a launch names is one of the agent's, looked for in what the agent says it offers as
// its conversation opens.
#[tokio::test]
async fn a_launch_of_antigravity_or_qwen_code_starts_on_the_model_it_names_and_not_at_all_on_one_the_agent_lacks() {
    let f = Fixture::with_qwen();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    let default = Some(AgentDefault {
        model: Some("gemini-4-carbon".into()),
        effort: None,
    });
    d.on_hub_message(HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            antigravity: default.clone(),
            claude: None,
            codex: None,
            qwen: default,
        },
    });
    // The default model of launch.defaults is Claude Code's: neither gets it.
    d.on_hub_message(HubToDaemon::LaunchDefaults {
        effort: None,
        model: Some(gasho_protocol::SessionModel("claude-mythos-5-2".into())),
    });
    for (agent, name) in [("antigravity", "Antigravity"), ("qwen", "Qwen Code")] {
        let sessions = if agent == "qwen" { &d.qwen } else { &d.antigravity };
        let model_of = |r: &Value| f.agy.conversation(r["sessionId"].as_str().unwrap()).unwrap().model;
        let screen = |id: &str, model: &str| -> HubToDaemon {
            serde_json::from_value(json!({
                "type": "session.launch", "requestId": format!("{agent}-{id}"), "cwd": f.folder, "agent": agent, "model": model,
            }))
            .unwrap()
        };
        // No model of the agent is known yet: the list is read as the conversation opens.
        assert_eq!(sessions.models(), None);
        let control = |model: &str| {
            let req = json!({ "op": "session.launch", "cwd": f.folder, "agent": agent, "model": model });
            d.on_control(req)
        };
        let gone = control("gpt-gone").await;
        assert_eq!(gone["ok"], json!(false), "{gone}");
        let said = gone["error"].as_str().unwrap();
        assert!(said.contains("「gpt-gone」") && said.contains(name), "{said}");
        // 4rtofl/Gasho.Daemon#637: the files of the log have the model asked for, and not those the agent offers.
        let why = said
            .strip_prefix(&format!("{name} のセッションを起動できませんでした："))
            .unwrap();
        let line = format!("could not start a session of {name}");
        crate::util::assert_logged_without_offers(&line, why);
        assert!(sessions.sessions().is_empty());
        until(|| f.agy.world.lock().unwrap().running == 0).await;
        // What was read of its models is kept, so that a screen can offer them.
        assert_eq!(sessions.models().map(|m| m.len()), Some(8));

        let r = control("claude-sonnet-5-5").await;
        assert_eq!(r, json!({ "ok": true, "sessionId": r["sessionId"] }));
        assert_eq!(model_of(&r), "claude-sonnet-5-5");
        let r = ask(&d, &mut sent, &mut seen, screen("there", "claude-opus-5-5")).await;
        assert_eq!(r, json!({ "ok": true, "sessionId": r["sessionId"] }));
        assert_eq!(model_of(&r), "claude-opus-5-5");
        let r = ask(&d, &mut sent, &mut seen, screen("gone", "gpt-gone")).await;
        assert_eq!(r["ok"], json!(false), "{r}");
        assert!(r["error"].as_str().unwrap().contains("「gpt-gone」"), "{r}");
        assert_eq!(sessions.sessions().len(), 2);

        // Without a model, the default one of agent.defaults, as before.
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": agent }))
            .await;
        assert_eq!(r, json!({ "ok": true, "sessionId": r["sessionId"] }));
        assert_eq!(model_of(&r), "gemini-4-carbon");

        // An agent that says nothing of its models: it cannot be told whether it has the one asked for.
        f.agy.world.lock().unwrap().without_models = true;
        let r = control("claude-sonnet-5-5").await;
        assert_eq!(r["ok"], json!(false), "{r}");
        assert!(r["error"].as_str().unwrap().contains("「claude-sonnet-5-5」"), "{r}");
        assert_eq!(sessions.sessions().len(), 3);
        f.agy.world.lock().unwrap().without_models = false;
        for s in sessions.sessions() {
            assert!(d.remove(&s.session_id).await.ok);
        }
        until(|| f.agy.world.lock().unwrap().running == 0).await;
    }
}

// 4rtofl/Gasho.Daemon#637: the agent may say what it was given.
#[tokio::test]
async fn why_an_agent_does_not_switch_to_the_model_of_a_launch_has_its_code_in_the_files_of_the_log() {
    const WHY: &str = "no seat for Fourth Coffee";
    let f = Fixture::with_qwen();
    f.agy
        .world
        .lock()
        .unwrap()
        .refuse_config
        .insert("model", internal_error(WHY));
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    for (agent, name) in [("antigravity", "Antigravity"), ("qwen", "Qwen Code")] {
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": agent, "model": "claude-opus-5-5" }))
            .await;
        let why = "モデル「claude-opus-5-5」に切り替えられませんでした：";
        assert_eq!(
            r["error"],
            format!("{name} のセッションを起動できませんでした：{why}{WHY}"),
            "{r}"
        );
        let line = format!("could not start a session of {name} {why}");
        crate::util::assert_logged(
            &format!("{line}{WHY}"),
            &format!("{line}session/set_config_option: … (code -32603)"),
        );
    }
    assert_eq!(crate::util::kept_with("Fourth Coffee"), Vec::<String>::new());
}

/// A session.launch of the Gasho server of a chat of Antigravity in `cwd`.
fn chat_launch(request_id: &str, cwd: &str) -> HubToDaemon {
    serde_json::from_value(json!({
        "type": "session.launch", "requestId": request_id, "cwd": cwd, "agent": "antigravity", "profile": "chat",
    }))
    .unwrap()
}

#[tokio::test]
async fn a_chat_of_antigravity_starts_which_its_operations_say() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    d.emit_capabilities();
    sent_now(&mut sent, &mut seen);
    assert_eq!(
        antigravity_told(&seen).unwrap()["operations"],
        json!([
            "effort",
            "files",
            "skills",
            "simplify",
            "gasshoMode",
            "plan",
            "goal",
            "orchestration",
            "chat"
        ])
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

    // It has no tool to read files with, so it takes images only (4rtofl/Gasho.Epic#1002).
    let attach = |rid: &str, name: &str, data: &[u8]| HubToDaemon::SessionInput {
        request_id: rid.into(),
        session_id: id.clone(),
        text: "見て".into(),
        model: None,
        effort: None,
        ultracode: None,
        fast: None,
        agent_model: None,
        agent_effort: None,
        files: Some(vec![gasho_protocol::InputFile {
            name: name.into(),
            data: base64::engine::general_purpose::STANDARD.encode(data),
        }]),
        via: None,
        simplify: None,
        gassho_mode: None,
        plan: None,
        goal: None,
        orchestration: None,
    };
    let attached = f.tmp.path().join("attachments").join(&id);
    let r = ask(&d, &mut sent, &mut seen, attach("pdf", "a.pdf", b"%PDF-1.4")).await;
    assert_eq!(r["error"], json!(crate::chat::AGY_IMAGES_ONLY));
    assert_eq!(std::fs::read_dir(&attached).unwrap().count(), 0);
    let r = ask(&d, &mut sent, &mut seen, attach("png", "a.png", b"\x89PNG\r\n\x1a\n")).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(std::fs::read_dir(&attached).unwrap().count(), 1);

    // The folder is a chat's from now on: a session started there without the profile is a chat too.
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(
        f.agy.world.lock().unwrap().starts.last().unwrap().1,
        crate::chat::agy_chat_args()
    );
}

// 4rtofl/Gasho.Epic#1260
#[tokio::test]
async fn a_file_attached_in_a_session_of_antigravity_is_read() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let r = d
        .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" }))
        .await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    let attached = f.tmp.path().join("attachments").join(&id);
    std::fs::create_dir_all(&attached).unwrap();
    let file = attached.join("20261208T090000-1-a.zip");
    std::fs::write(&file, b"PK").unwrap();
    d.on_hub_message(HubToDaemon::MediaGet {
        request_id: "r".into(),
        session_id: id,
        path: file.to_string_lossy().into_owned(),
        offset: gasho_protocol::Int(0),
        length: gasho_protocol::Int(2),
    });
    let mut seen = Vec::new();
    until(|| {
        sent_now(&mut sent, &mut seen);
        seen.iter().any(|m| m["type"] == "media")
    })
    .await;
    let read = seen.iter().find(|m| m["type"] == "media").unwrap();
    assert_eq!(read["media"]["data"], json!("UEs="), "{read}");
}

// ---- accounts (4rtofl/Gasho.Daemon#231) ----

const AGY_A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const AGY_B: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

/// A daemon whose accounts of Antigravity are "home" (in `agy-home`) and the two saved, AGY_A and AGY_B, each with a
/// login of its own; the stand-in is found logged in.
fn with_agy_accounts(f: &Fixture) -> (Arc<Daemon>, UnboundedReceiver<String>) {
    let dir = f.tmp.path();
    // The daemon's agy_home.
    let home = dir.join("agy-home");
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli/conversations")).unwrap();
    std::fs::write(home.join(".gemini/antigravity-cli/antigravity-oauth-token"), "home's").unwrap();
    for id in [AGY_A, AGY_B] {
        let cli = dir
            .join("accounts/antigravity")
            .join(id)
            .join(".gemini/antigravity-cli");
        std::fs::create_dir_all(&cli).unwrap();
        std::fs::write(cli.join("antigravity-oauth-token"), id).unwrap();
    }
    std::fs::write(
        dir.join("accounts.json"),
        format!(r#"{{"antigravity":{{"default":"home","accounts":["{AGY_A}","{AGY_B}"]}}}}"#),
    )
    .unwrap();
    f.daemon(Some(AgentStatus::Available))
}

async fn launch(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, f: &Fixture, account: Option<&str>) -> Value {
    let mut seen = Vec::new();
    ask(
        d,
        sent,
        &mut seen,
        HubToDaemon::SessionLaunch {
            request_id: format!("launch-{}", crate::managed::random_uuid()),
            cwd: f.folder.clone(),
            name: None,
            trust: None,
            agent: Some(AgentKind::Antigravity),
            effort: None,
            model: None,
            profile: None,
            account: account.map(String::from),
            tables: None,
            browser: None,
            g2rusl: None,
            gassho_mode: None,
            orchestration: None,
        },
    )
    .await
}

/// The HOME the stand-in's last start was given: None for "home" (gasho-daemon's own).
fn last_home(f: &Fixture) -> Option<String> {
    let (_, args) = f.agy.world.lock().unwrap().starts.last().unwrap().clone();
    args.iter().find_map(|a| a.strip_prefix("HOME=").map(String::from))
}

#[tokio::test]
async fn a_new_session_of_antigravity_starts_with_the_default_account_and_keeps_it() {
    let f = Fixture::new();
    let (d, mut sent) = with_agy_accounts(&f);
    let mut seen = Vec::new();
    d.emit_capabilities();
    sent_now(&mut sent, &mut seen);
    let caps = seen.iter().rev().find(|m| m["type"] == "capabilities").unwrap().clone();
    for k in [
        "canManageAntigravityAccounts",
        "canPickAntigravityAccount",
        "canAddApiAccount",
    ] {
        assert_eq!(caps[k], json!(true), "{k}: {caps}");
    }
    let listed: Vec<Value> = caps["accounts"]["antigravity"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].clone())
        .collect();
    assert_eq!(listed, [json!("home"), json!(AGY_A), json!(AGY_B)]);

    let r = launch(&d, &mut sent, &f, None).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(last_home(&f), None);
    let first = r["sessionId"].as_str().unwrap().to_string();

    // The default switches to AGY_B: the next session starts in its HOME, linked to home's conversations.
    assert_eq!(
        d.accounts.set_default(crate::accounts::Agent::Antigravity, AGY_B).await,
        Ok(true)
    );
    let r = launch(&d, &mut sent, &f, None).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let b = f.tmp.path().join("accounts/antigravity").join(AGY_B);
    assert_eq!(last_home(&f).as_deref(), Some(b.to_str().unwrap()));
    assert_eq!(
        std::fs::read_link(b.join(".gemini/antigravity-cli/conversations")).unwrap(),
        f.tmp.path().join("agy-home/.gemini/antigravity-cli/conversations")
    );
    let second = r["sessionId"].as_str().unwrap().to_string();
    // …and one asked for starts with it.
    let r = launch(&d, &mut sent, &f, Some(AGY_A)).await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let a = f.tmp.path().join("accounts/antigravity").join(AGY_A);
    assert_eq!(last_home(&f).as_deref(), Some(a.to_str().unwrap()));

    // Each session says its account, and keeps it.
    let infos = d.antigravity.sessions();
    let of = |id: &str| infos.iter().find(|s| s.session_id == id).unwrap().account.clone();
    assert_eq!(of(&first).as_deref(), Some("home"));
    assert_eq!(of(&second).as_deref(), Some(AGY_B));
    assert_eq!(d.antigravity.sessions_with_account(AGY_A).len(), 1);

    // One that runs with an account is not logged out without `force`.
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::AccountLogout {
            request_id: "out".into(),
            agent: AgentKind::Antigravity,
            account: AGY_B.into(),
            force: None,
        },
    )
    .await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert_eq!(r["inUse"], json!([second]), "{r}");
}

#[tokio::test]
async fn qwen_code_says_when_it_is_missing() {
    let f = Fixture::new();
    let (d, _) = f.daemon(None);
    let launch = |d: Arc<Daemon>, folder: String| async move {
        d.launch(&folder, None, false, Some(AgentKind::Qwen), false, None, None, None)
            .await
    };
    // With no Beta feature to enable (4rtofl/Gasho.Daemon#343).
    let r = launch(d.clone(), f.folder.clone()).await;
    assert_eq!(r.error.as_deref(), Some(super::QWEN_NOT_INSTALLED));
    // Nothing of it is told while it is not found.
    assert!(d.state.lock().unwrap().qwen.is_none());
}

// 4rtofl/Gasho.Daemon#301: only a session of Claude Code goes on with another account.
#[tokio::test]
async fn a_session_of_antigravity_is_not_switched_to_another_account() {
    let f = Fixture::new();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let r = launch(&d, &mut sent, &f, None).await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    let mut seen = Vec::new();
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        HubToDaemon::SessionSwitchAccount {
            request_id: "switch".into(),
            session_id: id,
            account: "home".into(),
        },
    )
    .await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("Claude Code のセッションだけ"),
        "{r}"
    );
}

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn a_session_of_antigravity_started_with_orchestration_is_told_its_models_while_it_is_logged_in_here() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let mut seen = Vec::new();
    let mut launch = json!({ "type": "session.launch", "requestId": "off", "cwd": f.folder, "agent": "antigravity" });
    let r = ask(
        &d,
        &mut sent,
        &mut seen,
        serde_json::from_value(launch.clone()).unwrap(),
    )
    .await;
    assert_eq!(r["ok"], true, "{r}");
    launch["requestId"] = json!("on");
    launch["orchestration"] = json!(true);
    let r = ask(&d, &mut sent, &mut seen, serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let new = f.agy.received("session/new");
    let of = |i: usize| new[i]["params"]["mcpServers"][0].clone();
    let rule = |i: usize| {
        new[i]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(of(0)["args"], json!(["mcp", "--tools", "visuals,steps"]));
    assert_eq!(of(0)["env"], json!([]));
    assert_eq!(of(1)["args"], json!(["mcp", "--tools", "visuals,steps,orchestration"]));
    assert_eq!(rule(1), format!("{}{}", rule(0), crate::orchestration::RULE_TEXT));

    let key = of(1)["env"][0]["value"].clone();
    let models = async || -> Vec<Value> {
        let call = json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_roster", "arguments": {} });
        let r = d.on_control(call).await;
        assert_eq!(r["result"]["isError"], false, "{r}");
        let text: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        text["models"].as_array().unwrap().clone()
    };
    let listed = models().await;
    assert!(listed.iter().all(|m| m["agent"] == "antigravity"), "{listed:?}");
    let ids: Vec<&str> = listed.iter().map(|m| m["model"].as_str().unwrap()).collect();
    assert_eq!(ids, crate::acp_rpc::tests::MODELS.map(|(id, _)| id));
    assert!(listed[0]["note"].as_str().is_some(), "{}", listed[0]);
    // Logged out, or gone: none of it is offered.
    for status in [AgentStatus::LoginRequired, AgentStatus::Unknown] {
        d.state.lock().unwrap().antigravity.as_mut().unwrap().status = status;
        assert!(models().await.is_empty());
    }
    d.state.lock().unwrap().antigravity = None;
    assert!(models().await.is_empty());
}

/// A session of Antigravity with the orchestration tools: its id, and their server's key.
async fn giver(f: &Fixture, d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>) -> (String, Value) {
    let launch = json!({ "type": "session.launch", "requestId": "giver", "cwd": f.folder, "agent": "antigravity", "orchestration": true });
    let r = ask(d, sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let key = f.agy.received("session/new")[0]["params"]["mcpServers"][0]["env"][0]["value"].clone();
    (r["sessionId"].as_str().unwrap().to_string(), key)
}

/// The answer to orchestration_delegate with `tasks`: one for each, in their order.
async fn delegated(d: &Arc<Daemon>, key: &Value, tasks: Value) -> Vec<Value> {
    let call = json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_delegate", "arguments": { "tasks": tasks } });
    let r = d.on_control(crate::control::parse_request(&call).unwrap()).await;
    assert_eq!(r["result"]["isError"], false, "{r}");
    let answer: Value = serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    answer["tasks"].as_array().unwrap().clone()
}

/// A session of Claude Code with the orchestration tools, so that none of agy has run: their server's key.
fn claude_giver(f: &Fixture, d: &Arc<Daemon>) -> Value {
    let mut m = crate::managed::ManagedSession::new("claude-1", "t-1", 1, &f.folder, "作業");
    m.orchestration = true;
    d.managed().add(m);
    d.bind_screen_key("claude-key", "claude-1");
    json!("claude-key")
}

#[tokio::test]
async fn the_models_of_antigravity_and_qwen_code_are_read_for_the_roster_before_any_session_of_theirs_has_run() {
    let f = Fixture::with_qwen();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let key = claude_giver(&f, &d);
    let answered = async |tool: &str, arguments: Value| -> Value {
        let call = json!({ "op": "orchestration.call", "key": key, "tool": tool, "arguments": arguments });
        let r = d.on_control(call).await;
        assert_eq!(r["result"]["isError"], false, "{r}");
        serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let models_of = |answer: &Value| -> Vec<(String, String)> {
        let s = |v: &Value| v.as_str().unwrap().to_string();
        let models = answer["models"].as_array().unwrap();
        models.iter().map(|m| (s(&m["agent"]), s(&m["model"]))).collect()
    };
    // Neither says its models: the answers say which could not be read, and why.
    f.agy.world.lock().unwrap().logged_in = false;
    let told = answered("orchestration_roster", json!({})).await;
    assert!(models_of(&told).is_empty());
    let unread = told["unread"].as_array().unwrap();
    assert_eq!(unread.len(), 2, "{told}");
    for (u, agent, why) in [(&unread[0], "antigravity", "agy"), (&unread[1], "qwen", "Qwen")] {
        assert_eq!(u["agent"], agent);
        assert!(u["reason"].as_str().unwrap().contains(why), "{u}");
    }
    d.refresh_qwen().await;
    let tasks = json!({ "tasks": [{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }] });
    let told = answered("orchestration_delegate", tasks).await;
    assert_eq!(told["tasks"][0]["status"], "failed", "{told}");
    assert_eq!(told["unread"][0]["agent"], "qwen", "{told}");
    f.agy.world.lock().unwrap().logged_in = true;
    d.state.lock().unwrap().antigravity.as_mut().unwrap().status = AgentStatus::Available;
    d.refresh_qwen().await;

    let asked = f.agy.received("session/new").len();
    let listed = ["antigravity", "qwen"]
        .iter()
        .flat_map(|a| crate::acp_rpc::tests::MODELS.map(|(id, _)| (a.to_string(), id.to_string())))
        .collect::<Vec<_>>();
    let told = answered("orchestration_roster", json!({})).await;
    assert_eq!(models_of(&told), listed);
    assert!(told.get("unread").is_none(), "{told}");
    // Each opened a conversation to say them, which is closed, and no session of Gasho's. It is not among the past
    // conversations of the folder worked in.
    assert_eq!(f.agy.received("session/new").len(), asked + 2);
    assert!(d.antigravity.history(&f.folder, true).await.is_empty());
    assert_eq!(f.agy.received("session/close").len(), 2);
    assert!(d.antigravity.sessions().is_empty() && d.qwen.sessions().is_empty());
    until(|| f.agy.world.lock().unwrap().running == 0).await;
    // Known now: not asked again.
    assert_eq!(models_of(&answered("orchestration_roster", json!({})).await), listed);
    assert_eq!(f.agy.received("session/new").len(), asked + 2);
}

#[tokio::test]
async fn a_subtask_is_given_to_a_role_before_any_session_of_its_models_agent_has_run() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let key = claude_giver(&f, &d);
    let tasks = json!([{ "prompt": "入口を調べる", "isolation": "read", "role": "コード調査" }]);
    let told = delegated(&d, &key, tasks).await;
    assert_eq!(
        (&told[0]["status"], &told[0]["agent"], &told[0]["model"]),
        (&json!("started"), &json!("antigravity"), &json!("gemini-4-carbon")),
        "{}",
        told[0]
    );
    // At the effort level recommended for the work.
    assert_eq!(told[0]["effort"], "low");
    let c = f.agy.conversation(told[0]["session"].as_str().unwrap()).unwrap();
    assert_eq!(c.level, "low");
}

// 4rtofl/Gasho.Daemon#507
#[tokio::test]
async fn a_subtask_starts_at_the_level_the_person_fixed_else_at_the_one_asked_for_else_at_its_models_own() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let key = claude_giver(&f, &d);
    // What the person's own sessions start with is not a subtask's.
    d.on_hub_message(HubToDaemon::AgentDefaults {
        defaults: AgentDefaults {
            antigravity: Some(AgentDefault {
                model: Some("claude-sonnet-5-5".into()),
                effort: Some("low".into()),
            }),
            claude: None,
            codex: None,
            qwen: None,
        },
    });
    // Codex is not here, and the agent does not list the second: each role goes on to the third.
    let candidates = json!([
        { "agent": "codex", "model": "gpt-6.3-astra" },
        { "agent": "antigravity", "model": "gemini-gone" },
        { "agent": "antigravity", "model": "gemini-4-carbon" },
    ]);
    let settings = json!({ "roles": [
        { "name": "下読み", "candidates": candidates },
        { "name": "読み合わせ", "effort": "xhigh", "candidates": candidates },
    ] });
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(m).unwrap());
    let task = |role: &str, effort: Option<&str>| {
        let mut t = json!({ "prompt": "調べる", "isolation": "read", "role": role });
        if let Some(e) = effort {
            t["effort"] = json!(e);
        }
        t
    };
    let tasks = json!([
        task("下読み", Some("medium")),
        // Carbon has no "xhigh" nor "max": its highest.
        task("下読み", Some("max")),
        task("下読み", None),
        task("読み合わせ", Some("low")),
    ]);
    let told = delegated(&d, &key, tasks).await;
    for (t, level, effort, fixed) in [
        (&told[0], "medium", json!("medium"), Value::Null),
        (&told[1], "high", json!("high"), Value::Null),
        (&told[2], "high", Value::Null, Value::Null),
        (&told[3], "high", json!("high"), json!("xhigh")),
    ] {
        assert_eq!(
            (&t["status"], &t["model"]),
            (&json!("started"), &json!("gemini-4-carbon")),
            "{t}"
        );
        assert_eq!((&t["effort"], &t["fixedEffort"]), (&effort, &fixed), "{t}");
        assert!(t.get("warning").is_none(), "{t}");
        let c = f.agy.conversation(t["session"].as_str().unwrap()).unwrap();
        assert_eq!((c.model.as_str(), c.level.as_str()), ("gemini-4-carbon", level), "{t}");
    }
}

/// git in `folder`, as someone who can commit.
fn commit_in(folder: &str, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .status()
        .unwrap();
    assert!(ok.success(), "{args:?}");
}

/// Makes `folder` a git repository with one commit.
fn repository_in(folder: &str) {
    commit_in(folder, &["init", "--quiet", "--initial-branch=main"]);
    commit_in(folder, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
}

fn repository(f: &Fixture) {
    repository_in(&f.folder);
}

/// The folders of the worktrees of the repository `folder`, itself first.
fn worktrees_in(folder: &str) -> Vec<String> {
    let out = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(folder)
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix("worktree ").map(String::from))
        .collect()
}

fn worktrees(f: &Fixture) -> Vec<String> {
    worktrees_in(&f.folder)
}

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn subtasks_that_change_nothing_run_side_by_side_in_the_folder_of_the_session_that_gives_them() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    // Neither ends its turn before it is let: both run at once.
    let tasks = json!([
        { "prompt": "区切り：入口を調べる", "isolation": "read", "name": "調査A", "agent": "antigravity", "model": "gemini-4-carbon", "effort": "max" },
        { "prompt": "区切り：出口を調べる\n詳しく", "isolation": "read", "role": "コード調査" },
    ]);
    let started = delegated(&d, &key, tasks).await;
    assert_eq!(started.len(), 2);
    for (t, name, effort) in [
        (&started[0], "調査A", json!("high")),
        (&started[1], "区切り：出口を調べる", json!("low")),
    ] {
        assert_eq!((&t["status"], &t["name"]), (&json!("started"), &json!(name)), "{t}");
        assert_eq!(
            (&t["agent"], &t["model"]),
            (&json!("antigravity"), &json!("gemini-4-carbon"))
        );
        // The nearest level the model has to the one asked for.
        assert_eq!(t["effort"], effort);
        assert!(t.get("branch").is_none() && t.get("folder").is_none(), "{t}");
        let id = t["session"].as_str().unwrap();
        let c = f.agy.conversation(id).unwrap();
        assert_eq!(
            (c.cwd.as_str(), c.model.as_str()),
            (f.folder.as_str(), "gemini-4-carbon")
        );
        // As its giver, it runs commands without asking (agy's "auto"): Gasho's hook refuses its writes.
        assert_eq!(c.mode, "auto");
        let listed = || {
            d.antigravity
                .sessions()
                .into_iter()
                .find(|s| s.session_id == id)
                .unwrap()
        };
        assert!(listed().launched_by.is_some_and(|p| p.session_id == parent));
        until(|| f.agy.conversation(id).unwrap().said.len() == 1).await;
        let (_, said) = f.agy.conversation(id).unwrap().said[0].clone();
        assert!(
            said.contains("ファイルは変えないでください") && said.contains("区切り："),
            "{said}"
        );
        assert_eq!(listed().status, gasho_protocol::SessionStatus::Busy);
    }
    assert_eq!(told_to_refuse_writes(&f), [false, true, true]);
    // No subtask can give subtasks of its own.
    for n in &f.agy.received("session/new")[1..] {
        assert_eq!(
            n["params"]["mcpServers"][0]["args"],
            json!(["mcp", "--tools", "visuals,steps"])
        );
    }
    assert_eq!(worktrees(&f).len(), 1);
}

/// Whether the hooks of each agy started were told to refuse its writes, in the order they started.
fn told_to_refuse_writes(f: &Fixture) -> Vec<bool> {
    let told = format!("{}={}", crate::agy_hooks::SESSION_ENV, crate::agy_hooks::READ_SESSION);
    let w = f.agy.world.lock().unwrap();
    w.starts.iter().map(|(_, args)| args.contains(&told)).collect()
}

// 4rtofl/Gasho.Daemon#610
#[test]
fn only_the_hooks_of_antigravity_are_told_of_the_session_they_run_in() {
    let told = |kind, read_only| {
        let env = super::agent_env(kind, Vec::new(), &[], false, read_only);
        env.into_iter()
            .find(|(k, _)| k == crate::agy_hooks::SESSION_ENV)
            .map(|(_, v)| v)
    };
    assert_eq!(told(AgentKind::Antigravity, false).as_deref(), Some("1"));
    assert_eq!(
        told(AgentKind::Antigravity, true).as_deref(),
        Some(crate::agy_hooks::READ_SESSION)
    );
    for kind in [AgentKind::Qwen, AgentKind::Codex] {
        assert_eq!(told(kind, false), None);
    }
}

// 4rtofl/Gasho.Daemon#610
#[tokio::test]
async fn a_subtask_that_changes_nothing_has_its_writes_refused_again_after_hibernating_and_is_not_forked() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
    let given = delegated(&d, &key, task).await;
    let id = given[0]["session"].as_str().unwrap();
    ended(&d, id, "done").await;

    let d = f.restart(d).await;
    d.antigravity.wake(id);
    until(|| told_of(&d, id).hibernation.is_none()).await;
    assert_eq!(f.agy.conversation(id).unwrap().mode, "auto");
    assert_eq!(told_to_refuse_writes(&f), [false, true, true]);

    // No copy of it goes on without that: Gasho forks no session of Antigravity.
    let r = d.fork(id, None, None, None).await;
    assert_eq!(
        r.error.as_deref(),
        Some("Antigravity のセッションは、フォークできません。")
    );
    assert_eq!(d.antigravity.sessions().len(), 2);
}

// 4rtofl/Gasho.Daemon#610
#[tokio::test]
async fn while_gashos_hook_is_taken_out_or_turned_off_or_cannot_be_put_in_a_subtask_that_changes_nothing_asks() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let file = f.tmp.path().join("agy-hooks.json");
    let off = f.tmp.path().join(crate::agy_hooks::OFF_FILE);
    let mode = async || {
        let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
        let given = delegated(&d, &key, task).await;
        f.agy.conversation(given[0]["session"].as_str().unwrap()).unwrap().mode
    };
    assert_eq!(mode().await, "auto");

    // As `antigravity-hooks uninstall` leaves it.
    crate::agy_hooks::uninstall(&file).unwrap();
    std::fs::write(&off, "").unwrap();
    assert_eq!(mode().await, "default");
    std::fs::remove_file(&off).unwrap();

    // Turned off in agy's `/hooks`.
    let mut entry = crate::agy_hooks::hook_entry(&super::agy_hook_program());
    entry["enabled"] = json!(false);
    std::fs::write(&file, json!({ "gasho": entry }).to_string()).unwrap();
    assert_eq!(mode().await, "default");

    // A file it cannot be put into.
    std::fs::write(&file, "[]").unwrap();
    assert_eq!(mode().await, "default");
}

#[tokio::test]
async fn each_subtask_that_changes_files_has_a_worktree_and_a_branch_of_its_own() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = |name: &str| json!({ "prompt": "直す", "isolation": "worktree", "name": name, "role": "実装" });
    let started = delegated(&d, &key, json!([task("Fix parser"), task("画面")])).await;
    let made = worktrees(&f);
    assert_eq!(made.len(), 3, "{made:?}");
    let beside = std::fs::canonicalize(f.tmp.path()).unwrap().join("work-worktrees");
    for (t, start) in started.iter().zip(["fix-parser-", "subtask-"]) {
        assert_eq!(t["status"], "started", "{t}");
        let (folder, branch) = (t["folder"].as_str().unwrap(), t["branch"].as_str().unwrap());
        assert!(branch.starts_with(start), "{branch}");
        assert_eq!(Path::new(folder), beside.join(branch));
        assert!(made.iter().any(|w| w == folder), "{made:?}");
        let c = f.agy.conversation(t["session"].as_str().unwrap()).unwrap();
        assert_eq!((c.cwd.as_str(), c.mode.as_str()), (folder, "auto"));
        until(|| {
            !f.agy
                .conversation(t["session"].as_str().unwrap())
                .unwrap()
                .said
                .is_empty()
        })
        .await;
        let (_, said) = f.agy.conversation(t["session"].as_str().unwrap()).unwrap().said[0].clone();
        assert!(said.contains(&format!("ブランチ {branch}")), "{said}");
        // Its sandbox does not reach the git folder of a worktree, not in its auto mode either.
        assert!(said.contains("コミットはしないでください"), "{said}");
    }
    assert_ne!(started[0]["folder"], started[1]["folder"]);
}

/// What a subtask is told with of the uncommitted changes that are not in its worktree: the warning, and the changes.
fn not_included(told: &Value) -> (Option<&str>, Option<&Value>) {
    assert_eq!(told["status"], "started", "{told}");
    (told.get("warning").and_then(Value::as_str), told.get("notIncluded"))
}

// 4rtofl/Gasho.Daemon#569
#[tokio::test]
async fn a_subtask_in_a_worktree_is_told_with_the_uncommitted_changes_that_are_not_in_it() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let work = Path::new(&f.folder);
    std::fs::write(work.join("a.txt"), "a\n").unwrap();
    commit_in(&f.folder, &["add", "a.txt"]);
    commit_in(&f.folder, &["commit", "--quiet", "-m", "a"]);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let give = async |isolation: &str| {
        let task = json!([{ "prompt": "直す", "isolation": isolation, "role": "実装" }]);
        delegated(&d, &key, task).await.remove(0)
    };
    // Nothing is uncommitted.
    assert_eq!(not_included(&give("worktree").await), (None, None));

    std::fs::write(work.join("a.txt"), "b\n").unwrap();
    std::fs::create_dir(work.join("新しい")).unwrap();
    std::fs::write(work.join("新しい/b.txt"), "b\n").unwrap();
    let told = give("worktree").await;
    let (warning, files) = not_included(&told);
    assert!(warning.is_some_and(|w| w.contains("入っていません")), "{told}");
    assert_eq!(files, Some(&json!([" M a.txt", "?? 新しい/b.txt"])));
    let made = Path::new(told["folder"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(made.join("a.txt")).unwrap(), "a\n");
    assert!(!made.join("新しい").exists());

    // In the folder itself, it has them.
    assert_eq!(not_included(&give("read").await), (None, None));
}

#[tokio::test]
async fn only_the_first_of_many_uncommitted_changes_are_told_with_how_many_more_there_are() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    for i in 0..25 {
        std::fs::write(Path::new(&f.folder).join(format!("{i:02}.txt")), "").unwrap();
    }
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "直す", "isolation": "worktree", "role": "実装" }]);
    let told = delegated(&d, &key, task).await.remove(0);
    let mut listed: Vec<String> = (0..20).map(|i| format!("?? {i:02}.txt")).collect();
    listed.push("… ほか 5 件".into());
    assert_eq!(not_included(&told).1, Some(&json!(listed)));
}

#[tokio::test]
async fn a_subtask_starts_also_when_the_uncommitted_changes_cannot_be_read_and_is_told_with_that() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    // `git status` fails with it, and `git worktree add` does not read it.
    std::fs::write(Path::new(&f.folder).join(".git/index"), "broken").unwrap();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "直す", "isolation": "worktree", "role": "実装" }]);
    let told = delegated(&d, &key, task).await.remove(0);
    let (warning, files) = not_included(&told);
    assert!(warning.is_some_and(|w| w.contains("調べられませんでした")), "{told}");
    assert_eq!(files, None);
}

#[tokio::test]
async fn a_subtask_that_cannot_start_is_told_with_why_and_the_others_run() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let of = |more: Value| {
        let mut t = json!({ "prompt": "調べる", "isolation": "read", "role": "コード調査" });
        t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        t
    };
    let tasks = json!([
        of(json!({ "agent": "codex", "model": "gpt-6.2-sol" })),
        of(json!({})),
        // The folder is no repository.
        of(json!({ "isolation": "worktree" })),
        of(json!({ "prompt": " " })),
        of(json!({ "prompt": "あ".repeat(20_000) })),
    ]);
    let told = delegated(&d, &key, tasks).await;
    let status: Vec<&str> = told.iter().map(|t| t["status"].as_str().unwrap()).collect();
    assert_eq!(status, ["failed", "started", "failed", "failed", "failed"]);
    for (i, why) in [
        (0, "gpt-6.2-sol"),
        (2, "git のリポジトリではない"),
        (3, "空です"),
        (4, "長すぎます"),
    ] {
        assert!(told[i]["error"].as_str().unwrap().contains(why), "{}", told[i]);
        assert!(told[i].get("session").is_none());
    }
    // The giver and the one that started.
    assert_eq!(f.agy.received("session/new").len(), 2);

    // More at once than may be, or none, starts nothing.
    for n in [0, crate::orchestration::MAX_TASKS + 1] {
        let call = json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_delegate", "arguments": { "tasks": vec![of(json!({})); n] } });
        let r = d.on_control(call).await;
        assert_eq!(r["result"]["isError"], true, "{r}");
    }
    assert_eq!(f.agy.received("session/new").len(), 2);
}

#[tokio::test]
async fn a_subtask_goes_no_further_than_the_mode_the_session_that_gives_it_is_in() {
    for (mode, changes, looks) in [
        ("accept-edits", Some("accept-edits"), "default"),
        ("default", Some("default"), "default"),
        // One that changes nothing gives none that would.
        ("plan", None, "default"),
    ] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        repository(&f);
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        let (parent, key) = giver(&f, &d, &mut sent).await;
        f.agy.switch(&parent, mode);
        until(|| d.antigravity.access(&parent) == Access::of_acp(Some(mode))).await;
        let mode_of = |t: &Value| f.agy.conversation(t["session"].as_str().unwrap()).unwrap().mode;
        let tasks = json!([
            { "prompt": "直す", "isolation": "worktree", "role": "実装" },
            { "prompt": "調べる", "isolation": "read", "role": "コード調査" },
        ]);
        let told = delegated(&d, &key, tasks).await;
        match changes {
            Some(m) => assert_eq!(mode_of(&told[0]), m),
            None => {
                assert!(
                    told[0]["error"].as_str().unwrap().contains("ファイルを変えない設定"),
                    "{}",
                    told[0]
                );
                assert_eq!(worktrees(&f).len(), 1);
            }
        }
        assert_eq!(mode_of(&told[1]), looks);
        // It asks the person about its writes, as before.
        assert!(!told_to_refuse_writes(&f).contains(&true), "{mode}");
    }
}

/// orchestration_collect with `arguments`: its answer, or why it was refused.
async fn collected(d: &Arc<Daemon>, key: &Value, arguments: Value) -> Result<Value, String> {
    let call =
        json!({ "op": "orchestration.call", "key": key, "tool": "orchestration_collect", "arguments": arguments });
    let r = d.on_control(crate::control::parse_request(&call).unwrap()).await;
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    if r["result"]["isError"] == true {
        return Err(text.to_string());
    }
    Ok(serde_json::from_str(text).unwrap())
}

#[tokio::test]
async fn the_replies_of_the_subtasks_that_ended_are_collected_with_what_their_worktrees_changed() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    assert_eq!(collected(&d, &key, json!({})).await, Ok(json!({ "subtasks": [] })));

    let tasks = json!([
        { "prompt": "入口を調べる", "isolation": "read", "name": "調査", "role": "コード調査" },
        { "prompt": "区切り：直す", "isolation": "worktree", "name": "fix", "role": "実装" },
    ]);
    let started = delegated(&d, &key, tasks).await;
    // What the subtask changes in its worktree: a commit, and a file that is not committed.
    let folder = Path::new(started[1]["folder"].as_str().unwrap());
    std::fs::write(folder.join("a.txt"), "a\n").unwrap();
    for args in [
        &["add", "a.txt"][..],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--quiet",
            "-m",
            "a を足す",
        ],
    ] {
        let git = std::process::Command::new("git")
            .args(args)
            .current_dir(folder)
            .status();
        assert!(git.unwrap().success(), "{args:?}");
    }
    std::fs::write(folder.join("b.txt"), "b\n").unwrap();

    // One still works when the time is up: it is told so, with what the other answered.
    let r = collected(&d, &key, json!({ "waitSeconds": 1 })).await.unwrap();
    let of = |r: &Value, i: usize| {
        let all = r["subtasks"].as_array().unwrap();
        all.iter()
            .find(|s| s["session"] == started[i]["session"])
            .unwrap()
            .clone()
    };
    let read = of(&r, 0);
    assert_eq!((&read["status"], &read["name"]), (&json!("done"), &json!("調査")));
    assert!(read["reply"].as_str().unwrap().contains("入口を調べる"), "{read}");
    assert!(read.get("changes").is_none());
    assert_eq!(of(&r, 1)["status"], "working");

    // Called again, it waits for the rest and returns as it ends.
    f.agy.release();
    let r = collected(&d, &key, json!({ "sessions": [started[1]["session"]] }))
        .await
        .unwrap();
    assert_eq!(r["subtasks"].as_array().unwrap().len(), 1);
    let fix = of(&r, 1);
    assert_eq!(fix["status"], "done", "{fix}");
    assert!(fix["reply"].as_str().unwrap().contains("書きおわり。"), "{fix}");
    let c = &fix["changes"];
    assert_eq!(c["branch"], started[1]["branch"]);
    assert_eq!(c["commits"].as_array().unwrap().len(), 1);
    assert!(c["commits"][0].as_str().unwrap().ends_with("a を足す"), "{c}");
    assert!(c["diffStat"][0].as_str().unwrap().contains("a.txt"), "{c}");
    assert_eq!(c["uncommitted"], json!(["?? b.txt"]));

    // gasho-daemon starts again: they are found by the records of the sessions.
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    let r = collected(&d, &key, json!({})).await.unwrap();
    for i in [0, 1] {
        assert_eq!(of(&r, i)["status"], "done", "{r}");
    }
}

// 4rtofl/Gasho.Daemon#622
#[tokio::test]
async fn a_subtask_over_acp_that_ended_goes_on_with_what_session_send_sends_and_is_told_by_that_turn() {
    for agent in ["antigravity", "qwen"] {
        let mut f = Fixture::with_qwen();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, _sent) = f.daemon(Some(AgentStatus::Available));
        d.refresh_qwen().await;
        let key = claude_giver(&f, &d);
        let task = json!([{ "prompt": "実装して", "isolation": "read", "agent": agent, "model": "gemini-4-carbon" }]);
        let started = delegated(&d, &key, task).await.remove(0);
        assert_eq!(started["agent"], agent, "{started}");
        let id = started["session"].as_str().unwrap();
        let told = async |arguments: Value| {
            let r = collected(&d, &key, arguments).await.unwrap();
            assert_eq!(r["subtasks"][0]["session"], id, "{r}");
            r["subtasks"][0].clone()
        };
        let first = told(json!({})).await;
        assert_eq!(first["status"], "done", "{first}");
        assert!(first["reply"].as_str().unwrap().contains("実装して"), "{first}");

        let send = json!({ "op": "session.input", "sessionId": id, "text": "区切り：指摘を直して" });
        let r = d.on_control(send).await;
        assert_eq!(r["ok"], json!(true), "{r}");
        let at_once = told(json!({ "waitSeconds": 0 })).await;
        assert_eq!(
            (&at_once["status"], &at_once["reply"]),
            (&json!("working"), &Value::Null),
            "{at_once}"
        );
        writing(&d, id).await;
        let on_the_way = told(json!({ "waitSeconds": 0 })).await;
        assert_eq!(on_the_way["status"], "working", "{on_the_way}");

        f.agy.release();
        let then = told(json!({})).await;
        assert_eq!(then["status"], "done", "{then}");
        assert!(then["reply"].as_str().unwrap().contains("指摘を直して"), "{then}");
        // The same conversation has both.
        let said = f.agy.conversation(id).unwrap().said;
        let asked: Vec<&str> = said
            .iter()
            .filter(|(r, _)| *r == "user")
            .map(|(_, t)| t.as_str())
            .collect();
        assert!(
            matches!(asked[..], [first, "区切り：指摘を直して"] if first.contains("実装して")),
            "{asked:?}"
        );
    }
}

/// Waits until the subtask `id` has begun to write its reply ("区切り" and "長く" have it stay there).
async fn writing(d: &Arc<Daemon>, id: &str) {
    let writes = || d.acp_of(id).unwrap().being_written(id);
    until(|| writes().as_deref() == Some("書きはじめ。")).await;
}

/// The session `id` as the screens are told it.
fn told_of(d: &Arc<Daemon>, id: &str) -> gasho_protocol::SessionInfo {
    let mut all = d.plugin_sessions();
    all.retain(|s| s.session_id == id);
    all.remove(0)
}

/// Its SessionInfo.subtask; null without one.
fn mark(d: &Arc<Daemon>, id: &str) -> Value {
    serde_json::to_value(told_of(d, id)).unwrap()["subtask"].clone()
}

/// Waits until the session `id` is marked as a subtask whose turn ended so.
async fn ended(d: &Arc<Daemon>, id: &str, outcome: &str) {
    until(|| mark(d, id)["outcome"] == outcome).await;
}

/// The only subtask of the session of `key`, as orchestration_collect tells it once it has ended.
async fn told(d: &Arc<Daemon>, key: &Value) -> Value {
    let r = collected(d, key, json!({})).await.unwrap();
    assert_eq!(r["subtasks"].as_array().unwrap().len(), 1, "{r}");
    r["subtasks"][0].clone()
}

fn assert_cut(t: &Value) {
    assert_eq!(
        (&t["status"], &t["reply"]),
        (&json!("failed"), &json!("書きはじめ。")),
        "{t}"
    );
    assert!(t["error"].as_str().unwrap().contains("途中で中断"), "{t}");
}

// 4rtofl/Gasho.Daemon#511: what it had written until then was told as its answer.
#[tokio::test]
async fn a_subtask_that_the_person_stopped_is_told_as_failed_with_what_it_had_written_and_as_done_once_it_went_on() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "長く調べる", "isolation": "read", "role": "コード調査" }]);
    let started = delegated(&d, &key, task).await;
    let id = started[0]["session"].as_str().unwrap();
    writing(&d, id).await;
    assert!(d.antigravity.interrupt(id).await.ok);
    assert_cut(&told(&d, &key).await);

    sent_now(&mut sent, &mut Vec::new());
    said_to_mock(&d, &mut sent, id, "続けて").await;
    let done = told(&d, &key).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["reply"].as_str().unwrap().starts_with("応答：続けて"), "{done}");
}

#[tokio::test]
async fn a_subtask_cut_with_gasho_daemon_is_told_as_failed_with_what_it_had_written_and_as_done_once_it_went_on() {
    // In a relay, as with nothing set: what is being written is kept as gasho-daemon ends.
    let mut f = Fixture::with_nothing_set();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "区切り：調べる", "isolation": "read", "role": "コード調査" }]);
    let started = delegated(&d, &key, task).await;
    let id = started[0]["session"].as_str().unwrap();
    writing(&d, id).await;
    d.exit().await;
    drop(d);
    until(|| {
        f.agy.end();
        f.relays().is_empty()
    })
    .await;
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    assert_cut(&told(&d, &key).await);

    said_to_mock(&d, &mut sent, id, "続けて").await;
    let done = told(&d, &key).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["reply"].as_str().unwrap().starts_with("応答：続けて"), "{done}");
}

/// Refuses, on the screen, what the subtask `id` asks the person for.
async fn refuse(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, id: &str) {
    let asks = || {
        let all = d.plugin_sessions();
        let asks = all.into_iter().find(|s| s.session_id == id)?.permission_requests?;
        Some(asks[0].id.clone())
    };
    until(|| asks().is_some()).await;
    let answer = json!({ "type": "permission.answer", "requestId": "refuse", "sessionId": id, "permissionId": asks(), "decision": "deny" });
    let r = ask(d, sent, &mut Vec::new(), serde_json::from_value(answer).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
}

fn assert_refused(t: &Value, until_then: &Value) {
    assert_eq!((&t["status"], &t["reply"]), (&json!("failed"), until_then), "{t}");
    assert!(t["error"].as_str().unwrap().contains("断り"), "{t}");
}

// 4rtofl/Gasho.Daemon#542: it was told only that it had stopped without an answer.
#[tokio::test]
async fn a_subtask_that_ends_without_an_answer_as_the_person_refused_what_it_asked_for_is_told_with_that() {
    let f = Fixture::with_qwen();
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let key = claude_giver(&f, &d);
    for agent in ["antigravity", "qwen"] {
        let task = json!([{ "prompt": "権限が要ること", "isolation": "read", "agent": agent, "model": CARBON }]);
        let started = delegated(&d, &key, task).await;
        assert_eq!(started[0]["status"], "started", "{}", started[0]);
        let id = started[0]["session"].as_str().unwrap();
        refuse(&d, &mut sent, id).await;
        let r = collected(&d, &key, json!({ "sessions": [id] })).await.unwrap();
        assert_refused(&r["subtasks"][0], &Value::Null);
    }
}

#[tokio::test]
async fn what_a_subtask_wrote_before_it_was_refused_is_not_its_answer_also_after_gasho_daemon_starts_again() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "区切り：権限が要ること", "isolation": "read", "role": "コード調査" }]);
    let started = delegated(&d, &key, task).await;
    let id = started[0]["session"].as_str().unwrap();
    writing(&d, id).await;
    f.agy.release();
    refuse(&d, &mut sent, id).await;
    let until_then = json!("書きはじめ。書きおわり。");
    assert_refused(&told(&d, &key).await, &until_then);

    drop(d);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    assert_refused(&told(&d, &key).await, &until_then);

    said_to_mock(&d, &mut sent, id, "続けて").await;
    let done = told(&d, &key).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["reply"].as_str().unwrap().starts_with("応答：続けて"), "{done}");
}

#[tokio::test]
async fn a_subtask_that_answers_after_the_person_refused_what_it_asked_for_is_done_with_its_answer() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "権限が要ること。断られたら答える", "isolation": "read", "role": "コード調査" }]);
    let started = delegated(&d, &key, task).await;
    refuse(&d, &mut sent, started[0]["session"].as_str().unwrap()).await;
    let done = told(&d, &key).await;
    assert_eq!(
        (&done["status"], &done["reply"]),
        (&json!("done"), &json!("やめておきます。")),
        "{done}"
    );
}

// 4rtofl/Gasho.Daemon#571: what it had said on the way was told with it.
#[tokio::test]
async fn the_reply_of_a_subtask_is_what_it_said_last_without_what_it_said_before_it_used_a_tool() {
    let f = Fixture::with_qwen();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let key = claude_giver(&f, &d);
    for agent in ["antigravity", "qwen"] {
        let task = json!([{ "prompt": "区切り：工程を書いてから答える", "isolation": "read", "agent": agent, "model": CARBON }]);
        let started = delegated(&d, &key, task).await;
        assert_eq!(started[0]["status"], "started", "{}", started[0]);
        let id = started[0]["session"].as_str().unwrap();
        writing(&d, id).await;
        f.agy.release();
        let r = collected(&d, &key, json!({ "sessions": [id] })).await.unwrap();
        let t = &r["subtasks"][0];
        assert_eq!(t["status"], "done", "{t}");
        assert!(t["reply"].as_str().unwrap().starts_with("応答："), "{agent}: {t}");
    }
}

// ---- the usage limits (4rtofl/Gasho.Daemon#511) ----

/// How agy 1.6.4 ends a turn at a usage limit.
const QUOTA: &str =
    "\n⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 4h20m47s.\n";
const CARBON: &str = "gemini-4-carbon";
const NEON: &str = "gemini-4-neon";

/// The limits of agy's models as usage.get has read them just now: of each, by its name, the share used of its five
/// hours, and in how many hours they are reset.
fn agy_used(d: &Arc<Daemon>, models: &[(&str, f64, i64)]) {
    let now = crate::util::now_ms();
    let groups: Vec<Value> = models
        .iter()
        .map(|(name, percent, hours)| {
            json!({ "name": name, "models": [name], "fiveHour": { "percent": percent, "resetsAt": now + hours * 3_600_000 } })
        })
        .collect();
    let usage = serde_json::from_value(json!({ "at": now, "groups": groups })).unwrap();
    let limits = super::super::reads::Limits::Antigravity(usage);
    d.limits_read(crate::accounts::Agent::Antigravity, crate::accounts::HOME, &limits);
}

#[tokio::test]
async fn a_subtask_is_given_past_a_model_nearly_used_up_from_the_share_the_person_set() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let role = json!({ "prompt": "調べる", "isolation": "read", "role": "実装" });
    let given = async |task: &Value| delegated(&d, &key, json!([task])).await.remove(0);
    // Its limits cannot be read here: it is used.
    assert_eq!(given(&role).await["model"], CARBON);

    let used = |percent: f64| agy_used(&d, &[("Gemini 4 Carbon", percent, 2), ("Gemini 4 Neon", 10.0, 2)]);
    used(89.0);
    assert_eq!(given(&role).await["model"], CARBON);
    used(90.0);
    let t = given(&role).await;
    assert_eq!((&t["status"], &t["model"]), (&json!("started"), &json!(NEON)), "{t}");
    assert_eq!(
        t["rerouted"][0]["from"],
        json!({ "agent": "antigravity", "model": CARBON })
    );
    let reason = t["rerouted"][0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("Gemini 4 Carbon の 5 時間の利用枠を 90% まで使っています"),
        "{reason}"
    );
    // The screen is told it with the session.
    let info = d.plugin_sessions().into_iter().find(|s| t["session"] == s.session_id);
    let rerouted = serde_json::to_value(info.unwrap().rerouted).unwrap();
    assert_eq!(rerouted[0]["from"]["model"], CARBON);
    assert_eq!(
        (&rerouted[0]["limit"]["kind"], &rerouted[0]["limit"]["percent"]),
        (&json!("near"), &json!(90.0))
    );

    // One that names its model is not given to another: it is told that it is near.
    let named = json!({ "prompt": "調べる", "isolation": "read", "agent": "antigravity", "model": CARBON });
    let t = given(&named).await;
    assert_eq!((&t["model"], t.get("rerouted")), (&json!(CARBON), None), "{t}");
    assert!(t["limit"].as_str().unwrap().contains("90%"), "{t}");

    // Used up, it could not do the work.
    used(100.0);
    let t = given(&named).await;
    let e = t["error"].as_str().unwrap_or_default();
    assert!(t["status"] == "failed" && e.contains("上限に達しています"), "{t}");
    used(90.0);

    // The share is the person's to set, for the next call.
    let settings = json!({ "roles": roles(), "limits": { "worker": 91 } });
    let settings = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(settings).unwrap());
    let t = given(&role).await;
    assert_eq!((&t["model"], t.get("rerouted")), (&json!(CARBON), None), "{t}");

    // None is left: nothing starts, and the one reset first is told.
    let before = f.agy.received("session/new").len();
    agy_used(&d, &[("Gemini 4 Carbon", 95.0, 3), ("Gemini 4 Neon", 99.0, 1)]);
    let t = given(&role).await;
    let e = t["error"].as_str().unwrap();
    assert!(
        t["status"] == "failed" && e.contains(&format!("いちばん早くリセットされるのは Antigravity の {NEON}")),
        "{e}"
    );
    assert_eq!(f.agy.received("session/new").len(), before);
}

#[tokio::test]
async fn the_limits_are_read_when_work_is_given_and_a_model_nearly_used_up_is_passed_over() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    // agy itself, as far as it tells its usage.
    let (agy, asked) = (f.tmp.path().join("agy"), f.tmp.path().join("asked"));
    let usage = json!({ "command": { "name": "usage", "data": { "groups": [
        { "name": "Gemini Models", "description": "Models within this group: Gemini 4 Carbon", "buckets": [
            { "window": "weekly", "remaining_fraction": 0.0625, "reset_time": "2099-01-01T00:00:00Z" },
            { "window": "5h", "remaining_fraction": 1 },
        ] },
    ] } } });
    let program = format!("#!/bin/sh\necho \"$*\" >> '{}'\necho '{usage}'\n", asked.display());
    crate::util::write_program(&agy, &program);
    f.bin = agy.to_string_lossy().into_owned();
    TEST_AGY.lock().unwrap().push((f.bin.clone(), f.agy.clone()));

    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
    for _ in 0..2 {
        let t = delegated(&d, &key, task.clone()).await.remove(0);
        assert_eq!(t["model"], NEON, "{t}");
        let reason = t["rerouted"][0]["reason"].as_str().unwrap();
        assert!(
            reason.contains("Gemini Models の週の利用枠を 93% まで使っています"),
            "{reason}"
        );
    }
    let asked = std::fs::read_to_string(asked).unwrap();
    assert_eq!(asked.lines().filter(|l| *l == "usage --json").count(), 1, "{asked}");
}

#[tokio::test]
async fn a_subtask_that_stops_at_a_usage_limit_goes_on_in_its_worktree_on_the_next_model_of_its_role() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    f.agy.world.lock().unwrap().spent.insert(CARBON, QUOTA);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let task = json!({ "prompt": "区切り：直す", "isolation": "worktree", "name": "fix", "role": "実装" });
    let first = delegated(&d, &key, json!([task])).await.remove(0);
    assert_eq!(first["model"], CARBON);
    // What it did until then: a file that is not committed.
    let folder = first["folder"].as_str().unwrap();
    std::fs::write(Path::new(folder).join("half.txt"), "半分\n").unwrap();
    f.agy.release();

    until(|| started_by(&d, &parent).len() == 2).await;
    let next = started_by(&d, &parent)
        .into_iter()
        .find(|s| first["session"] != s.session_id)
        .unwrap()
        .session_id;
    until(|| !f.agy.conversation(&next).unwrap().said.is_empty()).await;
    let c = f.agy.conversation(&next).unwrap();
    assert_eq!((c.cwd.as_str(), c.model.as_str()), (folder, NEON));
    let (_, said) = c.said[0].clone();
    assert!(
        said.contains("途中まで進め") && said.contains("コミットしていない変更") && said.ends_with("区切り：直す"),
        "{said}"
    );
    assert_eq!(worktrees(&f).len(), 2);
    f.agy.release();

    // The new one is told alone, also by the id of the one that stopped, which stays.
    let of = async |d: &Arc<Daemon>, arguments: Value| {
        let r = collected(d, &key, arguments).await.unwrap();
        let mut all = r["subtasks"].as_array().unwrap().clone();
        assert_eq!(all.len(), 1, "{r}");
        all.remove(0)
    };
    let done = of(&d, json!({})).await;
    assert_eq!(
        (&done["session"], &done["status"]),
        (&json!(next), &json!("done")),
        "{done}"
    );
    assert!(done["reply"].as_str().unwrap().contains("書きおわり。"), "{done}");
    assert_eq!(done["changes"]["branch"], first["branch"]);
    assert_eq!(done["changes"]["uncommitted"], json!(["?? half.txt"]));
    assert_eq!(done["rerouted"][0]["from"]["model"], CARBON);
    let reason = done["rerouted"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("上限に達しています（リセット："), "{reason}");
    assert_eq!(of(&d, json!({ "sessions": [first["session"]] })).await, done);
    assert_eq!(started_by(&d, &parent).len(), 2);

    // Until it is reset, the next work of the role goes past it.
    let t = delegated(
        &d,
        &key,
        json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]),
    )
    .await;
    assert_eq!(
        (&t[0]["model"], &t[0]["rerouted"][0]["from"]["model"]),
        (&json!(NEON), &json!(CARBON))
    );

    // gasho-daemon starts again: it still knows which went on with it, and gives it to no other.
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    let again = of(&d, json!({ "sessions": [first["session"]] })).await;
    assert_eq!(
        (&again["session"], &again["rerouted"]),
        (&json!(next), &done["rerouted"])
    );
}

// The worktree is one session's at a time.
#[tokio::test]
async fn a_subtask_that_goes_on_by_itself_while_the_next_model_is_got_ready_is_not_given_on() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    f.agy.world.lock().unwrap().spent.insert(CARBON, QUOTA);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let task = json!({ "prompt": "区切り：直す", "isolation": "worktree", "name": "fix", "role": "実装" });
    let first = delegated(&d, &key, json!([task])).await.remove(0);
    let id = first["session"].as_str().unwrap().to_string();

    let gate = Arc::new(tokio::sync::Notify::new());
    let asked_so_far = f.agy.received("session/new").len();
    f.agy.world.lock().unwrap().hold.insert("session/new", gate.clone());
    f.agy.release();
    until(|| f.agy.received("session/new").len() > asked_so_far).await;
    // Its limit was reset meanwhile, and the person has it go on.
    f.agy.world.lock().unwrap().spent.clear();
    said_to_mock(&d, &mut sent, &id, "続けて").await;
    let prompts = f.agy.received("session/prompt").len();
    gate.notify_one();
    until(|| f.agy.received("session/new").len() == asked_so_far + 1 && started_by(&d, &parent).len() == 1).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(started_by(&d, &parent).len(), 1);
    assert_eq!(f.agy.received("session/prompt").len(), prompts);
    let r = collected(&d, &key, json!({})).await.unwrap();
    assert_eq!(
        (&r["subtasks"][0]["session"], &r["subtasks"][0]["status"]),
        (&first["session"], &json!("done")),
        "{r}"
    );

    // It stops once more: that is another stop, and it is given on.
    f.agy.world.lock().unwrap().spent.insert(CARBON, QUOTA);
    said_to_mock(&d, &mut sent, &id, "続けて").await;
    until(|| started_by(&d, &parent).len() == 2).await;
    f.agy.release();
    let r = collected(&d, &key, json!({})).await.unwrap();
    assert_ne!(r["subtasks"][0]["session"], first["session"], "{r}");

    // Nothing but the person has the one before go on then: no automation, and no message sent at a time.
    for (from, taken) in [
        (InputFrom::Automation, false),
        (InputFrom::Control, false),
        (InputFrom::Screen, true),
    ] {
        let r = d
            .input_from("late", &id, "続けて", Switches::default(), Vec::new(), from)
            .await;
        assert_eq!(r.ok, taken, "{r:?}");
    }
}

// The mark of a turn cut before tells nothing of the one that stopped at a usage limit since.
#[tokio::test]
async fn a_subtask_that_went_on_after_a_cut_and_stops_at_a_usage_limit_is_working_until_the_next_model_goes_on() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (_, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "長く調べる", "isolation": "read", "role": "実装" }]);
    let first = delegated(&d, &key, task).await.remove(0);
    let id = first["session"].as_str().unwrap();
    writing(&d, id).await;
    assert!(d.antigravity.interrupt(id).await.ok);
    until(|| d.antigravity.sessions().iter().all(|s| s.status == SessionStatus::Idle)).await;
    sent_now(&mut sent, &mut Vec::new());

    let gate = Arc::new(tokio::sync::Notify::new());
    let asked_so_far = f.agy.received("session/new").len();
    {
        let mut w = f.agy.world.lock().unwrap();
        w.spent.insert(CARBON, QUOTA);
        w.hold.insert("session/new", gate.clone());
    }
    said_to_mock(&d, &mut sent, id, "続けて").await;
    until(|| f.agy.received("session/new").len() > asked_so_far).await;
    let r = collected(&d, &key, json!({ "waitSeconds": 0 })).await.unwrap();
    assert_eq!(
        (&r["subtasks"][0]["session"], &r["subtasks"][0]["status"]),
        (&first["session"], &json!("working")),
        "{r}"
    );
    gate.notify_one();
    // The next one is told to do the same, and stays writing until it is stopped.
    until(|| d.handed_to(id).is_some()).await;
    let r = collected(&d, &key, json!({ "waitSeconds": 0 })).await.unwrap();
    assert_ne!(r["subtasks"][0]["session"], first["session"], "{r}");
    assert_eq!(r["subtasks"][0]["status"], "working", "{r}");
}

#[tokio::test]
async fn a_subtask_is_tried_once_on_each_model_and_then_told_as_stopped_with_when_one_is_reset() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    for model in [CARBON, NEON] {
        f.agy.world.lock().unwrap().spent.insert(model, QUOTA);
    }
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let task = json!({ "prompt": "調べる", "isolation": "read", "role": "実装" });
    delegated(&d, &key, json!([task])).await;
    let r = collected(&d, &key, json!({})).await.unwrap();
    let all = r["subtasks"].as_array().unwrap();
    assert_eq!((all.len(), &all[0]["status"]), (1, &json!("failed")), "{r}");
    let e = all[0]["error"].as_str().unwrap();
    assert!(
        e.contains("上限に達しています") && e.contains("いちばん早くリセットされるのは"),
        "{e}"
    );
    assert_eq!(all[0]["rerouted"].as_array().unwrap().len(), 1, "{r}");
    // Asked again, it starts nothing more.
    collected(&d, &key, json!({})).await.unwrap();
    assert_eq!(started_by(&d, &parent).len(), 2);
}

#[tokio::test]
async fn a_subtask_on_the_model_it_names_and_one_that_ends_for_another_reason_stay_where_they_are() {
    const BUSY: &str = "Resource has been exhausted (e.g. check quota).";
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    f.agy
        .world
        .lock()
        .unwrap()
        .spent
        .extend([(CARBON, BUSY), (NEON, QUOTA)]);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let tasks = json!([
        { "prompt": "調べる", "isolation": "read", "name": "混雑", "role": "実装" },
        { "prompt": "調べる", "isolation": "read", "name": "指定", "agent": "antigravity", "model": NEON },
    ]);
    delegated(&d, &key, tasks.clone()).await;
    let r = collected(&d, &key, json!({})).await.unwrap();
    let of = |name: &str| {
        let all = r["subtasks"].as_array().unwrap();
        all.iter().find(|s| s["name"] == name).unwrap().clone()
    };
    // As without the limits: what it said last.
    assert_eq!(
        (&of("混雑")["status"], &of("混雑")["reply"]),
        (&json!("done"), &json!(BUSY)),
        "{r}"
    );
    let named = of("指定");
    assert_eq!(named["status"], "failed", "{r}");
    let e = named["error"].as_str().unwrap();
    assert!(
        e.contains("上限に達しています（リセット：") && e.contains("ほかのモデルには替えていません"),
        "{e}"
    );
    assert_eq!(started_by(&d, &parent).len(), 2);
    // Named again, it is not started before its limit is reset.
    let t = delegated(&d, &key, json!([tasks[1]])).await;
    assert!(
        t[0]["error"]
            .as_str()
            .unwrap()
            .contains("上限に達しています（リセット："),
        "{}",
        t[0]
    );
    assert_eq!(started_by(&d, &parent).len(), 2);
}

#[tokio::test]
async fn a_session_that_the_person_started_stops_at_a_usage_limit_as_it_did() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    f.agy.world.lock().unwrap().spent.insert(NEON, QUOTA);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    // Its own model is nearly used up already.
    agy_used(&d, &[("Gemini 4 Neon", 99.0, 1)]);
    let r = launch(&d, &mut sent, &f, None).await;
    let id = r["sessionId"].as_str().unwrap().to_string();
    assert_eq!(f.agy.conversation(&id).unwrap().model, NEON);
    let last = said_to_mock(&d, &mut sent, &id, "調べて").await;
    assert_eq!(last.trim(), QUOTA.trim());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let all = d.plugin_sessions();
    assert_eq!(all.len(), 1);
    assert_eq!((all[0].session_id.as_str(), &all[0].rerouted), (id.as_str(), &None));
    assert!(!f.tmp.path().join("subtasks.json").exists());
}

#[tokio::test]
async fn a_subtask_that_asks_the_person_is_told_at_once_with_what_it_asks_and_ends_once_answered() {
    for (prompt, reason, reply) in [
        ("権限が要ること", "許可", "許可を受けました"),
        ("質問がある", "A と B のどちらで進めますか？", ""),
    ] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        let (_, key) = giver(&f, &d, &mut sent).await;
        let tasks = json!([
            { "prompt": prompt, "isolation": "read", "role": "コード調査" },
            { "prompt": "区切り", "isolation": "read", "role": "コード調査" },
        ]);
        let started = delegated(&d, &key, tasks).await;
        // The other works on, and the wait is long: it does not go on until its end.
        let r = tokio::time::timeout(Duration::from_secs(20), collected(&d, &key, json!({})))
            .await
            .expect("told at once")
            .unwrap();
        let all = r["subtasks"].as_array().unwrap();
        let asks = all.iter().find(|s| s["session"] == started[0]["session"]).unwrap();
        assert_eq!(asks["status"], "waiting", "{r}");
        assert!(asks["reason"].as_str().unwrap().contains(reason), "{asks}");
        assert!(r["note"].as_str().unwrap().contains("利用者"), "{r}");
        if reply.is_empty() {
            continue;
        }
        let id = started[0]["session"].as_str().unwrap();
        let info = d
            .antigravity
            .sessions()
            .into_iter()
            .find(|s| s.session_id == id)
            .unwrap();
        let permission = info.permission_requests.unwrap()[0].id.clone();
        assert_eq!(
            d.antigravity.answer(id, &permission, PermissionDecision::Allow, None),
            None
        );
        let r = collected(&d, &key, json!({ "sessions": [id] })).await.unwrap();
        assert_eq!(r["subtasks"][0]["status"], "done", "{r}");
        assert!(r["subtasks"][0]["reply"].as_str().unwrap().contains(reply), "{r}");
    }
}

#[tokio::test]
async fn nothing_of_a_session_that_is_no_subtask_of_the_caller_is_collected() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    // One that it started with `gasho-daemon session launch`, and one of the person's.
    let mut others = vec![parent.clone()];
    for by in [Some(&parent), None] {
        let mut launch = json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity" });
        if let Some(p) = by {
            launch["launchedBy"] = json!(p);
        }
        let r = d.on_control(launch).await;
        others.push(r["sessionId"].as_str().unwrap().to_string());
    }
    // A subtask of another session with the tools.
    let launch = json!({ "type": "session.launch", "requestId": "two", "cwd": f.folder, "agent": "antigravity", "orchestration": true });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let second = f.agy.received("session/new")[3]["params"]["mcpServers"][0]["env"][0]["value"].clone();
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
    let theirs = delegated(&d, &second, task).await;
    others.push(theirs[0]["session"].as_str().unwrap().to_string());

    assert_eq!(collected(&d, &key, json!({})).await, Ok(json!({ "subtasks": [] })));
    for id in others.iter().map(String::as_str).chain(["nobody"]) {
        let e = collected(&d, &key, json!({ "sessions": [id] })).await.unwrap_err();
        assert!(e.contains("このセッションが任せたサブタスクではありません"), "{e}");
    }
    let r = collected(&d, &second, json!({})).await.unwrap();
    assert_eq!(r["subtasks"].as_array().unwrap().len(), 1);
}

// ---- The mock of Antigravity (mock_agents/agy.rs) ----

/// A session of the mock, started with the orchestration tools or without: it reaches the daemon over its control
/// socket, as it does with the mocks on.
async fn mocked(f: &mut Fixture, orchestration: bool) -> (Arc<Daemon>, UnboundedReceiver<String>, String) {
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    f.agy.world.lock().unwrap().mock = Some(f.tmp.path().join("mock-agy"));
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.start_control().await;
    let launch = json!({ "type": "session.launch", "requestId": "mock", "cwd": f.folder, "agent": "antigravity", "orchestration": orchestration });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let id = r["sessionId"].as_str().unwrap().to_string();
    (d, sent, id)
}

/// The last text of the session `id`.
async fn last_text(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, id: &str) -> String {
    let page = ask_page(d, sent, &mut Vec::new(), id).await;
    let blocks = page.last().and_then(|e| e["blocks"].as_array()?.last().cloned());
    blocks
        .and_then(|b| b["text"].as_str().map(String::from))
        .unwrap_or_default()
}

/// Sends `text` to the session `id`, and waits for the end of its turn: the last text of it.
async fn said_to_mock(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, id: &str, text: &str) -> String {
    let mut seen = Vec::new();
    let input = json!({ "type": "session.input", "requestId": "in", "sessionId": id, "text": text });
    let r = ask(d, sent, &mut seen, serde_json::from_value(input).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let ended = |m: &Value| m["type"] == "hook" && m["event"]["event"] == "Stop" && m["event"]["sessionId"] == id;
    tokio::time::timeout(Duration::from_secs(60), async {
        while !seen.iter().any(ended) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            sent_now(sent, &mut seen);
        }
    })
    .await
    .expect("the turn ends");
    last_text(d, sent, id).await
}

/// The sessions that `parent` started.
fn started_by(d: &Arc<Daemon>, parent: &str) -> Vec<gasho_protocol::SessionInfo> {
    let mut all = d.antigravity.sessions();
    all.retain(|s| s.launched_by.as_ref().is_some_and(|p| p.session_id == parent));
    all
}

// 4rtofl/Gasho.Daemon#501
#[tokio::test]
async fn the_mock_gives_work_to_sessions_of_their_own_and_sums_up_what_they_answered() {
    let mut f = Fixture::new();
    repository(&f);
    let (d, mut sent, parent) = mocked(&mut f, true).await;
    let last = said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-read").await;
    let given = started_by(&d, &parent);
    assert_eq!(given.len(), 3);
    assert!(given.iter().all(|s| s.cwd == f.folder));
    for name in ["構成を調べる", "README を読む", "試験を調べる"] {
        let line = format!("- {name}（antigravity・gemini-4-mock）：完了「");
        assert!(last.contains(&line), "{last}");
    }
    assert_eq!(worktrees(&f).len(), 1);

    let last = said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-worktree").await;
    assert_eq!(started_by(&d, &parent).len(), 5);
    assert_eq!(worktrees(&f).len(), 3);
    for name in ["add-icon", "add-banner"] {
        let start = format!("- {name}（antigravity・gemini-4-mock）：完了「");
        let line = last
            .lines()
            .find(|l| l.starts_with(&start))
            .unwrap_or_else(|| panic!("{last}"));
        assert!(line.contains(&format!("ブランチ `{name}-")), "{line}");
        assert!(line.ends_with("コミットしていない変更 1 件"), "{line}");
    }
}

#[tokio::test]
async fn the_mock_says_that_a_subtask_waits_for_the_person_and_it_goes_on_once_answered() {
    let mut f = Fixture::new();
    let (d, mut sent, parent) = mocked(&mut f, true).await;
    let last = said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-ask").await;
    assert!(
        last.contains("- 許可の要る作業（antigravity・gemini-4-mock）：確認待ち（"),
        "{last}"
    );
    let given = started_by(&d, &parent);
    assert_eq!(given.len(), 2);
    let asks = given
        .into_iter()
        .find(|s| s.name.as_deref() == Some("許可の要る作業"))
        .unwrap();
    let permission = asks.permission_requests.unwrap()[0].id.clone();
    let id = asks.session_id;
    assert_eq!(
        d.antigravity.answer(&id, &permission, PermissionDecision::Allow, None),
        None
    );
    tokio::time::timeout(Duration::from_secs(60), async {
        while !last_text(&d, &mut sent, &id)
            .await
            .starts_with("gasho-mock.txt を作りました")
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("it goes on");
}

// 4rtofl/Gasho.Daemon#554: what the screens show of subtasks, all at once.
#[tokio::test]
async fn the_mock_gives_work_that_asks_the_person_that_fails_and_that_is_done() {
    let mut f = Fixture::new();
    let (d, mut sent, parent) = mocked(&mut f, true).await;
    let last = said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-mixed").await;
    assert!(
        last.contains("- 許可の要る作業（antigravity・gemini-4-mock）：確認待ち（"),
        "{last}"
    );
    let given = started_by(&d, &parent);
    assert_eq!(given.len(), 4);
    let of = |name: &str| {
        let s = given.iter().find(|s| s.name.as_deref() == Some(name));
        s.unwrap().session_id.as_str()
    };
    for (name, outcome) in [
        ("図をかく", "done"),
        ("構成を調べる", "done"),
        ("上限で止まる作業", "failed"),
    ] {
        ended(&d, of(name), outcome).await;
    }
    let asks = of("許可の要る作業");
    assert!(told_of(&d, asks).permission_requests.is_some());
    assert_eq!(mark(&d, asks), json!({ "firstSessionId": asks }));
}

// 4rtofl/Gasho.Daemon#511
#[tokio::test]
async fn the_mock_gives_work_that_stops_at_a_usage_limit_and_says_when_no_other_model_can_take_it() {
    let mut f = Fixture::new();
    let (d, mut sent, parent) = mocked(&mut f, true).await;
    let candidates = json!([{ "agent": "antigravity", "model": "gemini-4-mock" }]);
    let settings = json!({ "roles": [{ "name": "実装", "candidates": candidates }] });
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(m).unwrap());
    let last = said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-limit").await;
    assert!(
        last.contains("- 上限で止まる作業（antigravity・gemini-4-mock）：失敗（"),
        "{last}"
    );
    assert!(
        last.contains("上限に達しています（リセット：") && last.contains("いちばん早くリセットされるのは"),
        "{last}"
    );
    assert_eq!(started_by(&d, &parent).len(), 1);
    // Until it is reset, a session on it is given nothing more.
    said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-limit").await;
    assert_eq!(started_by(&d, &parent).len(), 1);
}

// 4rtofl/Gasho.Daemon#512
#[tokio::test]
async fn the_mock_that_gives_work_and_stops_at_its_own_limit_has_the_person_asked_to_hand_it_on() {
    let mut f = Fixture::new();
    let (d, mut sent, parent) = mocked(&mut f, true).await;
    said_to_mock(&d, &mut sent, &parent, "/mock:orchestrate-stop").await;
    let handoff = || {
        let all = d.plugin_sessions();
        all.into_iter().find(|s| s.session_id == parent)?.handoff
    };
    until(|| handoff().is_some()).await;
    let h = handoff().unwrap();
    assert_eq!(
        (h.limit.agent, h.limit.kind),
        (AgentKind::Antigravity, gasho_protocol::OrchestrationLimitKind::Reached)
    );
    // The mock has one model, and no other agent is here.
    assert!(h.candidates.is_empty(), "{h:?}");
    assert_eq!(started_by(&d, &parent).len(), 1);
}

#[tokio::test]
async fn the_mock_started_without_the_orchestration_tools_starts_no_session() {
    let mut f = Fixture::new();
    let (d, mut sent, id) = mocked(&mut f, false).await;
    for scenario in [
        "orchestrate-read",
        "orchestrate-worktree",
        "orchestrate-ask",
        "orchestrate-mixed",
        "orchestrate-limit",
        "orchestrate-near",
        "orchestrate-stop",
        "handoff",
    ] {
        let last = said_to_mock(&d, &mut sent, &id, &format!("/mock:{scenario}")).await;
        assert!(
            last.ends_with(crate::mock_agents::orchestration::NO_TOOLS_TEXT),
            "{last}"
        );
    }
    assert_eq!(d.antigravity.sessions().len(), 1);
}

// 4rtofl/Gasho.Daemon#475, 14: a worktree is used while a session starts in it (worktrees.remove-unused).
#[tokio::test]
async fn the_folder_a_session_of_antigravity_starts_in_is_told_to_have_a_session_starting() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.state.lock().unwrap().listed_last = true;
    let top = std::fs::canonicalize(&f.folder).unwrap();
    let starting = async || {
        let why = d.worktree_in_use(&top, Duration::ZERO).await;
        why.is_some_and(|w| w.contains("起動している途中"))
    };
    assert!(!starting().await);
    let go = Arc::new(tokio::sync::Notify::new());
    f.agy.world.lock().unwrap().hold.insert("session/new", go.clone());
    let (at, cwd) = (d.clone(), f.folder.clone());
    let started = tokio::spawn(async move {
        let kind = AgentKind::Antigravity;
        at.launch_agent(
            kind,
            &cwd,
            None,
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
    // Held: it is no longer among what is to be held.
    until(|| !f.agy.world.lock().unwrap().hold.contains_key("session/new")).await;
    assert!(starting().await);
    go.notify_one();
    let r = started.await.unwrap();
    assert!(r.ok, "{r:?}");
    assert!(!starting().await);
}

// ---- the relay agy runs in unless it is turned off (the setting acp-relay; 4rtofl/Gasho.Daemon#529) ----

#[tokio::test]
async fn with_nothing_set_a_turn_of_antigravity_goes_on_while_gasho_daemon_starts_again_and_is_told_to_its_end() {
    let f = Fixture::with_nothing_set();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    assert_eq!(f.relays().len(), 1);
    f.send(&d, &id, "区切りて").await;

    let d = f.restart(d).await;
    assert_eq!(d.antigravity.sessions()[0].status, SessionStatus::Busy);
    f.agy.release();
    until(|| d.antigravity.sessions()[0].status == SessionStatus::Idle).await;
    let said: String = d
        .said_in(&id, 50)
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.role == "assistant")
        .map(|m| m.text)
        .collect();
    assert!(said.contains("書きはじめ。") && said.contains("書きおわり。"), "{said}");
    // The same process of agy all along.
    assert_eq!(f.agy.world.lock().unwrap().started, 1);
}

// The relay gives what agy said meanwhile as gasho-daemon starts, before it is connected to the Gasho server: dropped
// then, the reply was missing from a conversation open in a browser until it was opened again.
#[tokio::test]
async fn with_nothing_set_a_reply_that_ended_while_gasho_daemon_was_away_is_told_whole_once_it_is_connected() {
    let f = Fixture::with_nothing_set();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    f.send(&d, &id, "区切りて").await;
    d.exit().await;
    drop(d);
    f.agy.release();

    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.hub.set_connected_for_tests(None);
    d.antigravity.load().await;
    until(|| d.antigravity.sessions()[0].status == SessionStatus::Idle).await;
    d.hub.set_connected_for_tests(Some(Duration::ZERO));
    d.on_ready();
    let mut seen = Vec::new();
    sent_now(&mut sent, &mut seen);
    let told: Vec<&Value> = seen.iter().filter(|m| m["type"] == "transcript.append").collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["sessionId"], json!(id));
    let entries = told[0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(
        entries[0]["blocks"],
        json!([{ "type": "text", "text": "書きはじめ。書きおわり。応答：区切りて（text）" }])
    );
}

#[tokio::test]
async fn with_nothing_set_a_permission_agy_waits_for_is_still_asked_after_gasho_daemon_starts_again_and_is_answered() {
    let f = Fixture::with_nothing_set();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    f.send(&d, &id, "権限を試す").await;
    until(|| d.antigravity.sessions()[0].permission_requests.is_some()).await;

    let d = f.restart(d).await;
    until(|| d.antigravity.sessions()[0].permission_requests.is_some()).await;
    let asked = d.antigravity.sessions()[0].permission_requests.as_ref().unwrap()[0]
        .id
        .clone();
    assert!(
        d.antigravity
            .answer(&id, &asked, PermissionDecision::Allow, None)
            .is_none()
    );
    until(|| {
        let c = f.agy.conversation(&id).unwrap();
        c.said.last().is_some_and(|(_, t)| t.contains("許可を受けました"))
    })
    .await;
    until(|| d.antigravity.sessions()[0].status == SessionStatus::Idle).await;
}

#[tokio::test]
async fn with_the_relay_turned_off_agy_is_gasho_daemons_child_and_its_session_hibernates_as_gasho_daemon_starts_again()
{
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    f.send(&d, &id, "やあ").await;
    assert!(f.relays().is_empty());
    until(|| d.antigravity.sessions()[0].status == SessionStatus::Idle).await;

    let d = f.restart(d).await;
    assert!(d.antigravity.sessions()[0].hibernation.is_some());
}

#[tokio::test]
async fn where_no_relay_can_be_started_agy_runs_as_gasho_daemons_child() {
    let f = Fixture::with_nothing_set();
    // No folder can be made for the relays.
    std::fs::write(f.tmp.path().join("acp-relays"), "").unwrap();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    f.send(&d, &id, "やあ").await;
    until(|| f.agy.conversation(&id).unwrap().said.len() == 2).await;
    assert!(f.relays().is_empty());
}

// 4rtofl/Gasho.Daemon#530: gasho-daemon finds a turn cut as it starts, before it is connected to the Gasho server. What it
// said of the conversation then was dropped, and one open in a browser went on showing the turn as completed.
#[tokio::test]
async fn a_turn_found_cut_before_the_first_connection_is_told_in_the_conversation_once_connected() {
    let f = Fixture::new();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let id = f.launch(&d).await;
    f.send(&d, &id, "区切りて").await;
    d.exit().await;
    drop(d);

    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.hub.set_connected_for_tests(None);
    d.antigravity.load().await;
    d.hub.set_connected_for_tests(Some(Duration::ZERO));
    d.on_ready();
    let mut seen = Vec::new();
    sent_now(&mut sent, &mut seen);
    let told: Vec<&Value> = seen.iter().filter(|m| m["type"] == "transcript.append").collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["sessionId"], json!(id));
    assert_eq!(told[0]["entries"][0]["interrupted"], json!(true));
    // After the session it is of, and before the hook event of its end.
    let place = |what: &dyn Fn(&Value) -> bool| seen.iter().position(what).unwrap();
    let row = place(&|m| m["type"] == "transcript.append");
    assert!(place(&|m| m["type"] == "sessions") < row);
    assert!(row < place(&|m| m["event"]["event"] == "StopFailure"));
}

// ---- Plan, a goal and the orchestration tools with an input (4rtofl/Gasho.Daemon#585) ----

#[tokio::test]
async fn an_input_puts_antigravity_and_qwen_code_in_plan_gives_them_a_goal_and_qwen_code_no_orchestration_tools() {
    let f = Fixture::with_qwen();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let switches = |plan: Option<bool>, goal: bool, orchestration: Option<bool>| Switches {
        plan,
        goal,
        orchestration,
        ..Switches::default()
    };
    for agent in ["antigravity", "qwen"] {
        let r = d
            .on_control(json!({ "op": "session.launch", "cwd": f.folder, "agent": agent }))
            .await;
        let id = r["sessionId"].as_str().unwrap().to_string();
        let said = |text: &str| {
            let c = f.agy.conversation(&id).unwrap();
            c.said.iter().any(|(r, t)| *r == "user" && t == text)
        };
        let send = async |text: &str, s: Switches| {
            let r = d.input(text, &id, text, s, Vec::new()).await;
            until(|| {
                f.agy
                    .received("session/prompt")
                    .iter()
                    .any(|m| m["params"]["sessionId"] == json!(id))
            })
            .await;
            r
        };
        went(&send("試験が通るまで直す", switches(Some(true), true, None)).await);
        until(|| said("/goal 試験が通るまで直す")).await;
        assert_eq!(f.agy.conversation(&id).unwrap().mode, "plan");
        // The goal is that input's alone.
        went(&send("ありがとう", switches(None, false, None)).await);
        until(|| said("ありがとう")).await;
        let r = send("/compact", switches(None, true, None)).await;
        went_without(&r, SwitchField::Goal, "コマンド");
        until(|| said("/compact")).await;

        let r = send("任せて", switches(None, false, Some(true))).await;
        until(|| said("任せて")).await;
        assert_eq!(d.orchestrates(&id), agent == "antigravity");
        if agent == "qwen" {
            went_without(&r, SwitchField::Orchestration, "Qwen Code");
        } else {
            went(&r);
        }
    }
}

#[test]
fn qwen_codes_operations_have_plan_and_a_goal_but_no_orchestration() {
    use gasho_protocol::AgentOperation::{Effort, Files, GasshoMode, Goal, Plan, Simplify, Skills};
    assert_eq!(
        super::qwen_operations(None),
        [Effort, Files, Skills, Simplify, GasshoMode, Plan, Goal]
    );
}

// 4rtofl/Gasho.Daemon#651: from the message of the screen to the agent, for both agents.
#[tokio::test]
async fn the_gassho_mode_asked_for_on_the_screen_reaches_antigravity_and_qwen_code() {
    for agent in ["antigravity", "qwen"] {
        let f = Fixture::with_qwen();
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        d.refresh_qwen().await;
        let launch = json!({ "type": "session.launch", "requestId": "l", "cwd": f.folder, "agent": agent });
        let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
        assert_eq!(r["ok"], true, "{r}");
        for (text, on) in [("一つめ", true), ("二つめ", false)] {
            let n = f.agy.received("session/prompt").len();
            let input = json!({ "type": "session.input", "requestId": "i", "sessionId": r["sessionId"], "text": text, "gasshoMode": on });
            let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(input).unwrap()).await;
            assert_eq!(r["ok"], true, "{r}");
            until(|| f.agy.received("session/prompt").len() == n + 1).await;
            let blocks = f.agy.received("session/prompt")[n]["params"]["prompt"].clone();
            let noted = blocks.as_array().unwrap().last().unwrap()["text"] == json!(crate::gassho_mode::note_on());
            assert_eq!(noted, on, "{agent}: {blocks}");
        }
    }
}

// 4rtofl/Gasho.Epic#1841: with a stand-in for `codex`, never the real one.
#[tokio::test]
async fn the_sandbox_of_codex_is_probed_with_codex_sandbox_in_the_account_s_folder() {
    use crate::codex_sandbox::Probed;
    let tmp = tempfile::tempdir().unwrap();
    let (codex, asked) = (tmp.path().join("codex"), tmp.path().join("asked"));
    let env = [("CODEX_HOME".to_string(), "/accounts/work".to_string())];
    let probe = async |end: &str| {
        let words = format!("printf '%s\\n' \"$CODEX_HOME\" \"$@\" > '{}'", asked.display());
        crate::util::write_program(&codex, &format!("#!/bin/sh\n{words}\n{end}\n"));
        super::probe_codex_sandbox(codex.to_str().unwrap(), &env, "read-only", tmp.path()).await
    };
    let denied = "bwrap: setting up uid map: Permission denied";
    assert_eq!(
        probe(&format!("echo '{denied}' >&2; exit 1")).await,
        Probed::of(1, denied)
    );
    assert_eq!(
        std::fs::read_to_string(&asked).unwrap(),
        "/accounts/work\nsandbox\n-c\nsandbox_mode=\"read-only\"\n--\n/bin/true\n"
    );
    assert_eq!(probe("exit 0").await, Probed::Works);
    // A codex without the command, one that is stopped, and none.
    assert_eq!(
        probe("echo 'unrecognized subcommand' >&2; exit 2").await,
        Probed::Unknown
    );
    assert_eq!(
        probe(&format!("echo '{denied}' >&2; kill -9 $$")).await,
        Probed::Unknown
    );
    std::fs::remove_file(&codex).unwrap();
    let none = super::probe_codex_sandbox(codex.to_str().unwrap(), &env, "read-only", tmp.path()).await;
    assert_eq!(none, Probed::Unknown);
}
