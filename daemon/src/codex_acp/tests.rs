// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's sessions over ACP, against the stand-in for codex-acp (fake.rs): never the real codex-acp.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gasho_protocol::{
    AgentDefault, AgentModel, BackgroundTaskKind, HookEvent, Int, PermissionDecision, QuestionAnswer, SessionInfo,
    SessionInfoHibernation, SessionStatus, TranscriptBlock, TranscriptEntry, TranscriptEntryCompaction,
    TranscriptEntryRole,
};
use serde_json::{Value, json};

use super::fake::{FakeCodexAcp, MODELS, VERSION_LINE};
use super::{CODEX, codex_acp_version_of, merge_models};
use crate::acp_rpc::tests::until;
use crate::antigravity::{AgyImage, AgyInput, AgyOptions, AgySessions, AgySwitch};
use crate::codex_sessions::Folder;
use crate::session_args::Tools;

/// Each process started: (its folder, the account it runs with, the rule given to it).
type Starts = Arc<Mutex<Vec<(String, Option<String>, String)>>>;

struct Setup {
    _dir: tempfile::TempDir,
    acp: FakeCodexAcp,
    sessions: Arc<AgySessions>,
    events: Arc<Mutex<Vec<HookEvent>>>,
    appended: Arc<Mutex<Vec<TranscriptEntry>>>,
    starts: Starts,
    file: PathBuf,
    cwd: String,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir(&cwd).unwrap();
        let mut s = Setup {
            cwd: std::fs::canonicalize(&cwd).unwrap().to_string_lossy().into_owned(),
            file: dir.path().join("codex-acp-sessions.json"),
            _dir: dir,
            acp: FakeCodexAcp::new(),
            sessions: AgySessions::new(blank()),
            events: Arc::default(),
            appended: Arc::default(),
            starts: Arc::default(),
        };
        s.sessions = s.make();
        s
    }

    /// The sessions as gasho-daemon makes them when it starts (again).
    fn make(&self) -> Arc<AgySessions> {
        let acp = self.acp.clone();
        let (events, appended, starts) = (self.events.clone(), self.appended.clone(), self.starts.clone());
        AgySessions::new(AgyOptions {
            flavor: &CODEX,
            file: self.file.clone(),
            version: "1.23.0".into(),
            instructions: Arc::new(|_: Tools| "Gasho のルール".to_string()),
            mcp: Some(crate::session_args::GashoMcp {
                program: "/opt/gasho/current/gasho-daemon".into(),
                tools: Tools::default(),
                screen: None,
            }),
            // Gasho's MCP server is given when it has tools to give.
            mcp_tools: Arc::new(|| Tools {
                visuals: true,
                steps: true,
                ..Tools::default()
            }),
            screen_keys: None,
            start: Arc::new(move |cwd, _chat, account, instructions, handler| {
                starts
                    .lock()
                    .unwrap()
                    .push((cwd.into(), account.map(String::from), instructions.into()));
                Ok(acp.connect(handler))
            }),
            describe: Arc::new(|_| Box::pin(async { Some(Folder::default()) })),
            changed: Arc::new(|| {}),
            event: Arc::new(move |e| events.lock().unwrap().push(e)),
            append: Arc::new(move |_, entries| appended.lock().unwrap().extend(entries)),
            turn: Arc::new(|_, _| {}),
            turn_ended: Arc::new(|_, _| {}),
            command: Arc::new(|_, _| {}),
            logged_out: Arc::new(|_| {}),
            models_changed: Arc::new(|| {}),
        })
    }

    async fn launch(&self) -> String {
        self.launch_as(None).await
    }

    async fn launch_as(&self, account: Option<&str>) -> String {
        self.sessions
            .start(
                &self.cwd,
                None,
                None,
                None,
                None,
                false,
                false,
                account.map(String::from),
            )
            .await
            .unwrap()
            .0
    }

    fn info(&self, id: &str) -> SessionInfo {
        self.sessions
            .sessions()
            .into_iter()
            .find(|s| s.session_id == id)
            .unwrap()
    }

    fn entries(&self, id: &str) -> Vec<TranscriptEntry> {
        self.sessions.page(id, None, 1000).0
    }

    fn texts(&self, id: &str) -> Vec<(TranscriptEntryRole, String)> {
        self.entries(id)
            .into_iter()
            .flat_map(|e| {
                let role = e.role;
                e.blocks.into_iter().filter_map(move |b| match b {
                    TranscriptBlock::Text { text } => Some((role, text)),
                    TranscriptBlock::ToolUse { name, input, .. } => Some((role, format!("tool_use {name} {input}"))),
                    TranscriptBlock::ToolResult { content, is_error, .. } => {
                        Some((role, format!("tool_result {is_error} {content}")))
                    }
                    TranscriptBlock::Image => Some((role, "image".into())),
                    _ => None,
                })
            })
            .collect()
    }

    async fn send(&self, id: &str, text: &str) {
        let r = self.sessions.input(id, input(text), &AgySwitch::default()).await;
        assert!(r.ok, "{r:?}");
    }

    async fn idle(&self, id: &str) {
        until(|| self.info(id).status == SessionStatus::Idle).await;
    }

    async fn waiting(&self, id: &str) -> String {
        until(|| self.info(id).permission_requests.is_some()).await;
        self.info(id).permission_requests.unwrap()[0].id.clone()
    }

    fn events(&self) -> Vec<(String, Option<String>)> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .map(|e| (e.event.clone(), e.tool_name.clone()))
            .collect()
    }
}

fn blank() -> AgyOptions {
    AgyOptions {
        flavor: &CODEX,
        file: PathBuf::new(),
        version: String::new(),
        instructions: Arc::new(|_| String::new()),
        mcp: None,
        mcp_tools: Arc::new(Tools::default),
        screen_keys: None,
        start: Arc::new(|_, _, _, _, _| Err("none".into())),
        describe: Arc::new(|_| Box::pin(async { None })),
        changed: Arc::new(|| {}),
        event: Arc::new(|_| {}),
        append: Arc::new(|_, _| {}),
        turn: Arc::new(|_, _| {}),
        turn_ended: Arc::new(|_, _| {}),
        command: Arc::new(|_, _| {}),
        logged_out: Arc::new(|_| {}),
        models_changed: Arc::new(|| {}),
    }
}

fn input(text: &str) -> AgyInput {
    AgyInput {
        text: text.into(),
        ..AgyInput::default()
    }
}

/// The text blocks of the last prompt codex-acp was sent, joined.
fn last_prompt(acp: &FakeCodexAcp) -> Vec<Value> {
    acp.params("session/prompt").last().unwrap()["prompt"]
        .as_array()
        .unwrap()
        .clone()
}

// ---- 2: starting, a turn, stopping ----

#[tokio::test]
async fn a_session_of_codex_runs_over_codex_acp_an_input_starts_a_turn_and_stopping_cancels_it() {
    let s = Setup::new();
    let id = s.launch().await;
    let info = s.info(&id);
    assert_eq!(info.agent, Some(gasho_protocol::AgentKind::Codex));
    assert_eq!(info.status, SessionStatus::Idle);
    assert_eq!(s.acp.params("session/new")[0]["cwd"], json!(s.cwd));
    // The client says what it takes: forms, Codex's subagents as sessions, compactions.
    let init = &s.acp.params("initialize")[0];
    assert_eq!(init["clientCapabilities"]["elicitation"], json!({ "form": {} }));
    assert_eq!(init["clientCapabilities"]["subagents"], json!({}));
    assert_eq!(init["clientCapabilities"]["session"]["compaction"], json!({}));

    s.send(&id, "こんにちは").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：こんにちは"))).await;
    s.idle(&id).await;
    assert!(s.events().iter().any(|(e, _)| e == "UserPromptSubmit"));
    assert!(s.events().iter().any(|(e, _)| e == "Stop"));

    s.send(&id, "長く書いて").await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    until(|| s.acp.params("session/prompt").len() == 2).await;
    assert!(s.sessions.interrupt(&id).await.ok);
    s.idle(&id).await;
    assert_eq!(s.acp.params("session/cancel"), vec![json!({ "sessionId": id })]);
    assert!(s.texts(&id).iter().any(|(_, t)| t == "割り込まれました"));
    // What it had written is kept.
    assert!(s.texts(&id).iter().any(|(_, t)| t == "書きはじめ。"));
}

// ---- 4: the model and effort ----

#[tokio::test]
async fn the_model_and_effort_picked_for_an_input_go_to_codex_acp_as_its_config_options() {
    let s = Setup::new();
    let id = s.launch().await;
    let switch = AgySwitch {
        model: Some("gpt-5.1-mini".into()),
        agent_effort: Some("high".into()),
        effort: None,
    };
    let r = s.sessions.input(&id, input("切り替えて"), &switch).await;
    assert!(r.ok && r.warning.is_none(), "{r:?}");
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：切り替えて"))).await;
    let set: Vec<(Value, Value)> = s
        .acp
        .params("session/set_config_option")
        .into_iter()
        .map(|p| (p["configId"].clone(), p["value"].clone()))
        .collect();
    assert_eq!(
        set,
        vec![
            (json!("model"), json!("gpt-5.1-mini")),
            (json!("reasoning_effort"), json!("high"))
        ]
    );
    let t = s.acp.thread(&id).unwrap();
    assert_eq!((t.model.as_str(), t.effort.as_str()), ("gpt-5.1-mini", "high"));
    assert_eq!(s.info(&id).model.as_deref(), Some("gpt-5.1-mini"));
    assert_eq!(s.info(&id).agent_effort.as_deref(), Some("high"));
    // An effort the model does not have is refused, and nothing is sent.
    let wrong = AgySwitch {
        agent_effort: Some("xhigh".into()),
        ..AgySwitch::default()
    };
    assert!(!s.sessions.input(&id, input("無理"), &wrong).await.ok);
}

#[tokio::test]
async fn a_session_started_with_the_default_model_and_effort_has_them_in_session_new() {
    let s = Setup::new();
    let defaults = AgentDefault {
        model: Some("gpt-5.1-mini".into()),
        effort: Some("high".into()),
    };
    let (id, warning) = s
        .sessions
        .start(&s.cwd, None, None, Some(&defaults), None, false, false, None)
        .await
        .unwrap();
    assert_eq!(warning, None);
    // The models are read first (session/options), then given to session/new.
    assert_eq!(s.acp.params("session/options")[0]["cwd"], json!(s.cwd));
    assert_eq!(
        s.acp.params("session/new")[0]["configOptions"],
        json!([{ "configId": "model", "value": "gpt-5.1-mini" }, { "configId": "reasoning_effort", "value": "high" }])
    );
    let t = s.acp.thread(&id).unwrap();
    assert_eq!((t.model.as_str(), t.effort.as_str()), ("gpt-5.1-mini", "high"));
    assert!(s.acp.params("session/set_config_option").is_empty());

    // A default model codex-acp does not offer is left out, and said to be.
    let other = AgentDefault {
        model: Some("gpt-0".into()),
        effort: None,
    };
    let (_, warning) = s
        .sessions
        .start(&s.cwd, None, None, Some(&other), None, false, false, None)
        .await
        .unwrap();
    assert!(warning.unwrap().contains("gpt-0"));
    assert_eq!(s.acp.params("session/new")[1].get("configOptions"), None);
}

#[tokio::test]
async fn without_session_options_the_defaults_are_set_once_the_session_has_opened() {
    let s = Setup::new();
    s.acp.world.lock().unwrap().without_options = true;
    let defaults = AgentDefault {
        model: Some("gpt-5.1-mini".into()),
        effort: Some("high".into()),
    };
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, Some(&defaults), None, false, false, None)
        .await
        .unwrap();
    assert!(s.acp.params("session/options").is_empty());
    let t = s.acp.thread(&id).unwrap();
    assert_eq!((t.model.as_str(), t.effort.as_str()), ("gpt-5.1-mini", "high"));
}

#[tokio::test]
async fn codex_acps_models_are_read_before_any_session_and_named_as_the_app_servers_list_names_them() {
    let s = Setup::new();
    assert_eq!(s.sessions.models(), None);
    s.sessions.read_models(&s.cwd, None).await.unwrap();
    let models = s.sessions.models().unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, MODELS.iter().map(|m| m.0).collect::<Vec<_>>());
    // The default model's efforts are its own, as codex-acp gave them.
    assert_eq!(models[0].efforts, vec!["low", "medium", "high", "xhigh"]);
    // No session was opened: the process that read them is not left running.
    until(|| s.acp.world.lock().unwrap().running == 0).await;

    // The app-server's list names the same models: Gasho shows them by the same ids and names on either path.
    let server = vec![
        AgentModel {
            id: "gpt-5.2-codex".into(),
            name: "gpt-5.2-codex".into(),
            efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            default_effort: Some("medium".into()),
        },
        AgentModel {
            id: "gpt-5.1-mini".into(),
            name: "GPT-5.1-Mini".into(),
            efforts: vec!["medium".into(), "high".into()],
            default_effort: Some("medium".into()),
        },
    ];
    let merged = merge_models(Some(models), Some(server.clone())).unwrap();
    assert_eq!(merged, server);
    // Without the app-server's list, codex-acp's stands, a display name made from an id named by the id.
    let alone = merge_models(s.sessions.models(), None).unwrap();
    assert_eq!(alone[0].id, "gpt-5.2-codex");
    assert_eq!(alone[0].name, "gpt-5.2-codex");
    assert_eq!(alone[1].name, "gpt-5.1-mini");
    // Without codex-acp's, the app-server's stands.
    assert_eq!(merge_models(None, Some(server.clone())), Some(server));
}

// ---- 5: the context used ----

#[tokio::test]
async fn the_context_used_is_shown_as_a_session_of_codex_shows_it() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "数えて").await;
    until(|| s.info(&id).context.is_some()).await;
    let c = s.info(&id).context.unwrap();
    assert_eq!((c.used, c.size), (Int(25840), Int(258400)));
    assert_eq!(c.percent, 10.0);
}

// ---- 6: permissions ----

#[tokio::test]
async fn allow_allow_from_now_on_and_deny_answer_codex_acp_with_its_own_options() {
    let s = Setup::new();
    let id = s.launch().await;
    for (decision, option) in [
        (PermissionDecision::Allow, "allow_once"),
        (PermissionDecision::Always, "allow_for_session"),
        (PermissionDecision::Deny, "decline"),
    ] {
        s.send(&id, "権限が要ること").await;
        let permission = s.waiting(&id).await;
        let asked = s.info(&id).permission_requests.unwrap()[0].clone();
        // As a card of Codex's: its command, and what "from now on" allows.
        assert_eq!(asked.tool_name, "Bash");
        assert_eq!(asked.summary.as_deref(), Some("touch x.txt"));
        assert_eq!(asked.always.as_deref(), Some("このセッションの間、同じコマンド"));
        assert_eq!(s.info(&id).status, SessionStatus::Waiting);
        assert_eq!(s.sessions.answer(&id, &permission, decision, None), None);
        until(|| s.texts(&id).iter().any(|(_, t)| *t == format!("答え：{option}"))).await;
        s.idle(&id).await;
        assert_eq!(
            s.acp.world.lock().unwrap().answers.last().unwrap(),
            &json!({ "outcome": { "outcome": "selected", "optionId": option } })
        );
    }
}

#[tokio::test]
async fn deny_goes_on_without_running_the_command_also_when_codex_acp_offers_cancel_first() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "権限が要ること（止めるが先）").await;
    let permission = s.waiting(&id).await;
    assert_eq!(
        s.sessions.answer(&id, &permission, PermissionDecision::Deny, None),
        None
    );
    until(|| s.texts(&id).iter().any(|(_, t)| t == "答え：decline")).await;
    s.idle(&id).await;
    // As the app-server's session answers "decline": the turn goes on, and is not cut off.
    assert!(!s.texts(&id).iter().any(|(_, t)| t == "割り込まれました"));
}

#[tokio::test]
async fn allowing_from_now_on_by_codexs_rule_is_named_as_lasting_in_every_codex_and_preferred_as_the_app_server_does() {
    let s = Setup::new();
    let id = s.launch().await;
    for (text, decision, option) in [
        (
            "権限が要ること（ルール）",
            PermissionDecision::Always,
            "accept_execpolicy_amendment",
        ),
        // No decline offered: deny is the one choice to reject there is, which ends the turn in Codex.
        ("権限が要ること（ルール）", PermissionDecision::Deny, "cancel"),
        // Both offered: the rule, as the app-server's session offers it (codex_map's command_always).
        (
            "権限が要ること（ルールとセッション）",
            PermissionDecision::Always,
            "accept_execpolicy_amendment",
        ),
    ] {
        s.send(&id, text).await;
        let permission = s.waiting(&id).await;
        let asked = s.info(&id).permission_requests.unwrap()[0].clone();
        // A rule stays in Codex's rules and allows such commands in every session of Codex: the card says so.
        assert_eq!(
            asked.always.as_deref(),
            Some("ずっと・すべての Codex で、「touch x.txt」で始まるコマンド")
        );
        assert_eq!(s.sessions.answer(&id, &permission, decision, None), None);
        until(|| s.texts(&id).iter().any(|(_, t)| *t == format!("答え：{option}"))).await;
        s.idle(&id).await;
    }
}

#[tokio::test]
async fn allowing_an_mcp_tool_from_now_on_is_named_for_the_session_or_for_good_as_codex_acp_offers_it() {
    let s = Setup::new();
    let id = s.launch().await;
    for (text, option, said) in [
        // Both: for the session, as the app-server's session offers it.
        (
            "権限が要ること（MCP）",
            "allow_session",
            "このセッションの間、同じコマンド",
        ),
        // Only always: it stays for the tool's calls to come, and the card says so.
        (
            "権限が要ること（MCP（ずっと））",
            "allow_always",
            "ずっと・すべての Codex で、このツール",
        ),
    ] {
        s.send(&id, text).await;
        let permission = s.waiting(&id).await;
        let asked = s.info(&id).permission_requests.unwrap()[0].clone();
        assert_eq!(asked.always.as_deref(), Some(said), "{text}");
        assert_eq!(
            s.sessions.answer(&id, &permission, PermissionDecision::Always, None),
            None
        );
        until(|| s.texts(&id).iter().any(|(_, t)| *t == format!("答え：{option}"))).await;
        s.idle(&id).await;
    }
}

#[tokio::test]
async fn allowing_from_now_on_that_gasho_cannot_name_is_not_offered() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "権限が要ること（ホスト）").await;
    let permission = s.waiting(&id).await;
    assert_eq!(s.info(&id).permission_requests.unwrap()[0].always, None);
    assert!(
        s.sessions
            .answer(&id, &permission, PermissionDecision::Always, None)
            .is_some()
    );
    assert_eq!(
        s.sessions.answer(&id, &permission, PermissionDecision::Allow, None),
        None
    );
    until(|| s.texts(&id).iter().any(|(_, t)| t == "答え：allow_once")).await;
    s.idle(&id).await;
}

// ---- 7: questions ----

#[tokio::test]
async fn a_question_codex_acp_asks_as_a_form_is_shown_and_its_answer_goes_back() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "質問して").await;
    let permission = s.waiting(&id).await;
    let asked = s.info(&id).permission_requests.unwrap()[0].clone();
    assert_eq!(asked.tool_name, "AskUserQuestion");
    let q = &asked.questions.unwrap()[0];
    assert_eq!(q.question, "A と B のどちらで進めますか？");
    assert_eq!(
        q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        vec!["A", "B"]
    );
    let answers = vec![QuestionAnswer {
        picked: vec![Int(1)],
        text: None,
    }];
    assert_eq!(
        s.sessions
            .answer(&id, &permission, PermissionDecision::Allow, Some(&answers)),
        None
    );
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("答え："))).await;
    assert_eq!(
        s.acp.world.lock().unwrap().answers.last().unwrap(),
        &json!({ "action": "accept", "content": { "q0": "B" } })
    );
}

// ---- 8: images and files ----

#[tokio::test]
async fn an_image_goes_as_an_image_and_a_file_as_a_resource_link() {
    let s = Setup::new();
    let id = s.launch().await;
    let file = format!("{}/メモ 1.txt", s.cwd);
    std::fs::write(&file, "x").unwrap();
    let sent = AgyInput {
        text: "見て".into(),
        images: vec![AgyImage {
            mime_type: "image/png".into(),
            path: format!("{}/a.png", s.cwd),
            data: "iVBORw0KGgo=".into(),
        }],
        files: vec![file.clone()],
        ..AgyInput::default()
    };
    assert!(s.sessions.input(&id, sent, &AgySwitch::default()).await.ok);
    until(|| !s.acp.params("session/prompt").is_empty()).await;
    let prompt = last_prompt(&s.acp);
    assert_eq!(
        prompt[0],
        json!({ "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" })
    );
    assert_eq!(prompt[1]["type"], json!("resource_link"));
    assert_eq!(
        prompt[1]["uri"],
        json!(format!("file://{}/%E3%83%A1%E3%83%A2%201.txt", s.cwd))
    );
    assert_eq!(prompt[1]["name"], json!("メモ 1.txt"));
    assert_eq!(prompt[2], json!({ "type": "text", "text": "見て" }));
}

// ---- 9: commands and /compact ----

#[tokio::test]
async fn the_commands_codex_acp_lists_are_offered_after_a_slash_and_compact_goes_to_it() {
    let s = Setup::new();
    let id = s.launch().await;
    until(|| s.sessions.skills(&id).skills.is_some_and(|k| !k.is_empty())).await;
    let names: Vec<String> = s
        .sessions
        .skills(&id)
        .skills
        .unwrap()
        .into_iter()
        .map(|k| k.name)
        .collect();
    assert_eq!(names, vec!["compact", "review", "my-skill"]);

    s.send(&id, "/compact").await;
    until(|| !s.acp.params("session/prompt").is_empty()).await;
    assert_eq!(last_prompt(&s.acp), vec![json!({ "type": "text", "text": "/compact" })]);
    // The compaction shows as Codex's does.
    until(|| {
        s.entries(&id)
            .iter()
            .any(|e| e.compaction == Some(TranscriptEntryCompaction::Mark))
    })
    .await;
}

// ---- 10: Gasho's rule and MCP server ----

#[tokio::test]
async fn the_rule_goes_as_the_system_prompt_and_gashos_mcp_server_in_mcp_servers() {
    let s = Setup::new();
    let id = s.launch().await;
    let new = &s.acp.params("session/new")[0];
    assert_eq!(
        new["systemPrompt"],
        json!({ "mode": "append", "content": [{ "type": "text", "text": "Gasho のルール" }] })
    );
    let servers = new["mcpServers"].as_array().unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0]["name"], json!(crate::mcp::SERVER_NAME));
    assert_eq!(servers[0]["command"], json!("/opt/gasho/current/gasho-daemon"));
    // Not given to the process: one codex-acp runs every session of the account.
    assert_eq!(s.starts.lock().unwrap()[0].2, "");
    let t = s.acp.thread(&id).unwrap();
    assert_eq!(t.system_prompt.as_deref(), Some("Gasho のルール"));
    assert_eq!(t.cwd, s.cwd);
    assert_eq!(t.mcp_servers.as_array().map(Vec::len), Some(1));
}

// ---- 11: subagents ----

#[tokio::test]
async fn a_subagent_shows_as_an_agent_call_and_as_work_in_the_background_as_codexs_do() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "サブエージェントに任せて").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("子の答えを受けました"))).await;
    s.idle(&id).await;
    let texts = s.texts(&id);
    // The call that started it, with what it was asked, and its end with what it said.
    assert!(
        texts.iter().any(|(r, t)| *r == TranscriptEntryRole::Assistant
            && t.starts_with("tool_use Agent")
            && t.contains("README を読んで")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|(r, t)| *r == TranscriptEntryRole::User && t.contains("README は短い。")),
        "{texts:?}"
    );
    // What the subagent itself said is not the session's.
    assert!(!texts.iter().any(|(_, t)| t == "README は短い。"));
    // Its tools are told as the session's, as Codex's subagents' are.
    let events = s.events();
    assert!(
        events.contains(&("PreToolUse".into(), Some("Bash".into()))),
        "{events:?}"
    );
    assert!(
        events.contains(&("PostToolUse".into(), Some("Bash".into()))),
        "{events:?}"
    );
    // It worked in the background, and is no longer listed once it has ended.
    assert!(s.info(&id).background.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn a_subagent_at_work_is_listed_among_the_sessions_work_in_the_background() {
    let s = Setup::new();
    let id = s.launch().await;
    let rpc_seen = s.sessions.clone();
    // The subagent's announcement and its running state, as codex-acp sends them on the parent.
    rpc_seen.on_test_update(
        &id,
        json!({ "sessionUpdate": "subagent_update", "sessionId": "child-1", "capabilities": {}, "title": "explorer" }),
    );
    rpc_seen.on_test_update(
        &id,
        json!({ "sessionUpdate": "subagent_update", "sessionId": "child-1", "state": { "state": "running" } }),
    );
    let background = s.info(&id).background.unwrap();
    assert_eq!(background.len(), 1);
    assert_eq!(background[0].id, "child-1");
    assert_eq!(background[0].kind, BackgroundTaskKind::Agent);
    assert_eq!(background[0].title, "explorer");
    rpc_seen.on_test_update(
        &id,
        json!({ "sessionUpdate": "subagent_update", "sessionId": "child-1", "state": { "state": "idle", "stopReason": "end_turn" } }),
    );
    assert!(s.info(&id).background.unwrap_or_default().is_empty());
}

// ---- 12: hibernating, and opening again with session/load ----

#[tokio::test]
async fn a_session_left_alone_hibernates_and_its_next_input_opens_it_again_with_session_load() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "一つめ").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：一つめ"))).await;
    s.idle(&id).await;

    s.sessions.hibernate_idle(0).await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    until(|| s.acp.world.lock().unwrap().closed == vec![id.clone()]).await;
    // Its process ran no other session: it ends.
    until(|| s.acp.world.lock().unwrap().running == 0).await;

    s.send(&id, "二つめ").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：二つめ"))).await;
    let load = s.acp.params("session/load");
    assert_eq!(load.len(), 1);
    assert_eq!(load[0]["sessionId"], json!(id));
    assert_eq!(load[0]["cwd"], json!(s.cwd));
    // The rule goes again: a process started anew has not kept it.
    assert_eq!(load[0]["systemPrompt"]["content"][0]["text"], json!("Gasho のルール"));
    assert!(s.acp.params("session/resume").is_empty());
    // What codex-acp replays stands for what Gasho kept: nothing twice.
    let said: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == TranscriptEntryRole::User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(said, vec!["一つめ", "二つめ"]);
}

#[tokio::test]
async fn without_session_close_a_session_hibernates_by_its_process_ending_once_no_other_session_runs_in_it() {
    let s = Setup::new();
    s.acp.world.lock().unwrap().without_close = true;
    let one = s.launch().await;
    let two = s.launch().await;
    assert_eq!(s.acp.world.lock().unwrap().started, 1);
    s.sessions.hibernate_idle(0).await;
    assert!(s.acp.params("session/close").is_empty());
    until(|| s.acp.world.lock().unwrap().running == 0).await;
    for id in [&one, &two] {
        assert_eq!(s.info(id).hibernation, Some(SessionInfoHibernation::Hibernated));
    }
    s.send(&one, "起きて").await;
    until(|| s.texts(&one).iter().any(|(_, t)| t.starts_with("応答：起きて"))).await;
    assert_eq!(s.acp.world.lock().unwrap().started, 2);
}

#[tokio::test]
async fn the_sessions_kept_come_back_hibernated_after_a_restart_and_open_again_with_session_load() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "前の発言").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：前の発言"))).await;
    s.idle(&id).await;
    let again = s.make();
    again.load().await;
    let info = again.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(info.agent, Some(gasho_protocol::AgentKind::Codex));
    let r = again.input(&id, input("続き"), &AgySwitch::default()).await;
    assert!(r.ok);
    until(|| s.acp.params("session/load").len() == 1).await;
}

// ---- 13, 14: "!" ----

#[tokio::test]
async fn a_command_after_an_exclamation_mark_runs_in_the_folder_and_goes_with_the_next_message() {
    let s = Setup::new();
    let id = s.launch().await;
    let bang = AgyInput {
        text: "!pwd; echo おわり".into(),
        shell: true,
        ..AgyInput::default()
    };
    assert!(s.sessions.input(&id, bang, &AgySwitch::default()).await.ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("<bash-stdout>"))).await;
    s.idle(&id).await;
    let texts = s.texts(&id);
    assert!(texts.contains(&(
        TranscriptEntryRole::User,
        "<bash-input>pwd; echo おわり</bash-input>".into()
    )));
    let out = format!(
        "<bash-stdout>{}\nおわり\n</bash-stdout><bash-stderr></bash-stderr>",
        s.cwd
    );
    assert!(texts.contains(&(TranscriptEntryRole::User, out.clone())), "{texts:?}");
    // Codex was told nothing yet.
    assert!(s.acp.params("session/prompt").is_empty());

    s.send(&id, "今のを見て").await;
    until(|| !s.acp.params("session/prompt").is_empty()).await;
    let prompt = last_prompt(&s.acp);
    let text = prompt[0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("<bash-input>pwd; echo おわり</bash-input>\n"),
        "{text}"
    );
    assert!(text.contains(&out), "{text}");
    assert!(text.ends_with("今のを見て"), "{text}");
    // Shown as typed.
    assert!(s.texts(&id).contains(&(TranscriptEntryRole::User, "今のを見て".into())));
    // Sent once.
    s.idle(&id).await;
    s.send(&id, "次").await;
    until(|| s.acp.params("session/prompt").len() == 2).await;
    assert_eq!(last_prompt(&s.acp), vec![json!({ "type": "text", "text": "次" })]);
}

#[tokio::test]
async fn stopping_stops_a_command_after_an_exclamation_mark() {
    let s = Setup::new();
    let id = s.launch().await;
    let bang = AgyInput {
        text: "!sleep 30; echo のこり".into(),
        shell: true,
        ..AgyInput::default()
    };
    assert!(s.sessions.input(&id, bang, &AgySwitch::default()).await.ok);
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    let began = std::time::Instant::now();
    assert!(s.sessions.interrupt(&id).await.ok);
    s.idle(&id).await;
    assert!(began.elapsed() < std::time::Duration::from_secs(10));
    // Its output has nothing after the sleep (the command itself names it).
    assert!(
        !s.texts(&id)
            .iter()
            .any(|(_, t)| t.starts_with("<bash-stdout>") && t.contains("のこり"))
    );
    assert!(s.texts(&id).iter().any(|(_, t)| t.starts_with("<bash-input>sleep 30")));
    // Codex is not asked to cancel: nothing of its ran.
    assert!(s.acp.params("session/cancel").is_empty());
}

#[tokio::test]
async fn an_exclamation_mark_from_elsewhere_than_the_screen_goes_to_codex_as_it_is() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "!ls").await;
    until(|| !s.acp.params("session/prompt").is_empty()).await;
    assert_eq!(last_prompt(&s.acp), vec![json!({ "type": "text", "text": "!ls" })]);
}

// ---- 15: accounts ----

#[tokio::test]
async fn the_sessions_of_two_accounts_run_in_two_processes_and_those_of_one_in_one() {
    let s = Setup::new();
    let a = s.launch_as(Some("home")).await;
    let b = s.launch_as(Some("work")).await;
    let a2 = s.launch_as(Some("home")).await;
    let starts: Vec<Option<String>> = s.starts.lock().unwrap().iter().map(|(_, a, _)| a.clone()).collect();
    assert_eq!(starts, vec![Some("home".to_string()), Some("work".to_string())]);
    assert_eq!(s.acp.world.lock().unwrap().running, 2);
    for (id, account) in [(&a, "home"), (&b, "work"), (&a2, "home")] {
        assert_eq!(s.info(id).account.as_deref(), Some(account));
    }
    // Both run side by side.
    s.send(&a, "Aから").await;
    s.send(&b, "Bから").await;
    until(|| s.texts(&a).iter().any(|(_, t)| t.starts_with("応答：Aから"))).await;
    until(|| s.texts(&b).iter().any(|(_, t)| t.starts_with("応答：Bから"))).await;
    // Removing one leaves the process its account's other session runs in.
    assert!(s.sessions.remove(&a).await.ok);
    assert_eq!(s.acp.world.lock().unwrap().running, 2);
    assert!(s.sessions.remove(&a2).await.ok);
    until(|| s.acp.world.lock().unwrap().running == 1).await;
}

// ---- finding codex-acp ----

#[test]
fn the_version_is_read_from_what_codex_acp_version_prints() {
    assert_eq!(codex_acp_version_of(VERSION_LINE).as_deref(), Some("2.16.1"));
    assert_eq!(codex_acp_version_of("2.17.0\n").as_deref(), Some("2.17.0"));
    assert_eq!(codex_acp_version_of("codex-acp"), None);
}

#[test]
fn codexs_tools_are_named_as_a_session_of_codex_names_them() {
    let block = |update: Value| match super::tool_use(&update).unwrap() {
        TranscriptBlock::ToolUse { name, input, .. } => (name, serde_json::from_str::<Value>(&input).unwrap()),
        b => panic!("{b:?}"),
    };
    assert_eq!(
        block(json!({ "toolCallId": "1", "kind": "execute", "title": "ls -la",
            "rawInput": { "command": "/bin/zsh -lc 'ls -la'", "cwd": "/w" } })),
        ("Bash".into(), json!({ "command": "ls -la" }))
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "2", "kind": "read", "title": "Read file 'a.txt'", "locations": [{ "path": "a.txt" }] })
        ),
        ("Bash".into(), json!({ "command": "Read file 'a.txt'" }))
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "3", "kind": "execute", "title": "gasho: set_steps",
            "rawInput": { "server": "gasho", "tool": "set_steps", "arguments": { "steps": [] } } })
        ),
        ("mcp__gasho__set_steps".into(), json!({ "steps": [] }))
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "4", "kind": "edit", "title": "Edit files", "locations": [{ "path": "/w/a.rs" }] })
        )
        .0,
        "apply_patch"
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "5", "kind": "search", "title": "Searching the Web",
            "rawInput": { "query": "acp", "action": null } })
        ),
        ("WebSearch".into(), json!({ "query": "acp" }))
    );
    assert_eq!(
        block(json!({ "toolCallId": "7", "kind": "search", "title": "Web search",
            "rawInput": { "type": "webSearch", "id": "7", "query": "", "action": null } })),
        ("WebSearch".into(), json!({}))
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "8", "title": "Find in page for 'acp' in https://example.com/",
            "rawInput": { "type": "webSearch", "id": "8", "query": "",
                "action": { "type": "findInPage", "url": "https://example.com/", "pattern": "acp" } } })
        ),
        (
            "WebSearch".into(),
            json!({ "url": "https://example.com/", "pattern": "acp" })
        )
    );
    assert_eq!(
        block(
            json!({ "toolCallId": "6", "name": "view_image", "kind": "read", "title": "View Image /w/a.png",
            "rawInput": { "path": "/w/a.png" } })
        ),
        ("Read".into(), json!({ "file_path": "/w/a.png" }))
    );
}

#[tokio::test]
async fn a_web_search_shows_as_websearch_with_what_it_searched_for_once_it_has_as_codexs_does() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "検索して").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("調べました"))).await;
    s.idle(&id).await;
    let texts = s.texts(&id);
    let calls: Vec<&String> = texts
        .iter()
        .map(|(_, t)| t)
        .filter(|t| t.starts_with("tool_use"))
        .collect();
    // One call, as the app-server's session shows one: WebSearch, with the query and its action's fields.
    assert_eq!(
        calls,
        vec![&format!(
            "tool_use WebSearch {}",
            serde_json::to_string_pretty(&json!({ "query": "acp の仕様", "queries": ["acp の仕様"] })).unwrap()
        )],
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|(r, t)| *r == TranscriptEntryRole::User && t.starts_with("tool_result false"))
    );
    let events = s.events();
    assert!(
        events.contains(&("PreToolUse".into(), Some("WebSearch".into()))),
        "{events:?}"
    );
    assert!(
        events.contains(&("PostToolUse".into(), Some("WebSearch".into()))),
        "{events:?}"
    );
    assert!(!events.iter().any(|(_, t)| t.as_deref() == Some("Bash")), "{events:?}");
}

#[tokio::test]
async fn a_web_search_is_not_shown_before_it_has_ended_and_then_shows_what_its_end_told() {
    let s = Setup::new();
    let id = s.launch().await;
    let start = json!({ "sessionUpdate": "tool_call", "toolCallId": "ws_1", "kind": "search", "title": "Web search",
        "status": "in_progress", "rawInput": { "type": "webSearch", "id": "ws_1", "action": null } });
    s.sessions.on_test_update(&id, start);
    // Started: told as a hook, not shown yet.
    assert!(
        !s.texts(&id).iter().any(|(_, t)| t.starts_with("tool_use")),
        "{:?}",
        s.texts(&id)
    );
    assert!(s.events().contains(&("PreToolUse".into(), Some("WebSearch".into()))));
    // Its end, with a page it opened.
    let end = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "ws_1", "title": "Open page: https://example.com/",
        "status": "completed", "rawInput": { "type": "webSearch", "id": "ws_1", "query": "",
            "action": { "type": "openPage", "url": "https://example.com/" } } });
    s.sessions.on_test_update(&id, end);
    let texts = s.texts(&id);
    let calls: Vec<&String> = texts
        .iter()
        .map(|(_, t)| t)
        .filter(|t| t.starts_with("tool_use"))
        .collect();
    assert_eq!(
        calls,
        vec![&format!(
            "tool_use WebSearch {}",
            serde_json::to_string_pretty(&json!({ "url": "https://example.com/" })).unwrap()
        )],
        "{texts:?}"
    );
    assert!(s.events().contains(&("PostToolUse".into(), Some("WebSearch".into()))));
}

#[test]
fn what_session_load_replays_is_taken_only_for_a_conversation_gasho_kept_nothing_of() {
    let entry = |text: &str| TranscriptEntry {
        blocks: vec![TranscriptBlock::Text { text: text.into() }],
        compaction: None,
        interrupted: None,
        is_sidechain: None,
        queued: None,
        role: TranscriptEntryRole::User,
        stop_blocked: None,
        ts: None,
        uuid: text.into(),
    };
    let replayed = vec![entry("一つめ"), entry("応答")];
    assert_eq!(crate::antigravity::merge_replayed(&[], replayed.clone()), replayed);
    assert!(crate::antigravity::merge_replayed(&[entry("一つめ")], replayed).is_empty());
}
