// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's sessions over ACP, against the stand-in for codex-acp (fake.rs): never the real codex-acp.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gasho_protocol::{
    AgentDefault, AgentModel, BackgroundTaskKind, HookEvent, Int, PermissionAccess, PermissionDecision,
    PermissionRequestInfo, QuestionAnswer, SandboxProblemKind, SessionInfo, SessionInfoHibernation, SessionPermissions,
    SessionStatus, TranscriptBlock, TranscriptEntry, TranscriptEntryCompaction, TranscriptEntryRole,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::fake::{FakeCodexAcp, MODELS, Modes, VERSION_LINE};
use super::{
    CODEX, MAX_KEPT, ModeOption, codex_acp_version_of, keep_call, merge_models, mode_rank, narrows, permissions_of,
    widens,
};
use crate::acp_relay::tests::fake_launch_of;
use crate::acp_relay::{AgentCommand, Relays, Speaks};
use crate::acp_rpc::tests::until;
use crate::antigravity::{AgyImage, AgyInput, AgyOptions, AgyRelay, AgySessions, AgySwitch, SandboxProbe};
use crate::codex_permissions::{NOT_GIVEN, NOT_NARROWED, NOT_OFFERED, OF_CHAT, OF_SUBTASK};
use crate::codex_sandbox::Probed;
use crate::codex_sessions::Folder;
use crate::mcp::StartOptions;
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::session_args::{ScreenKeys, Tools};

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
    /// The setting acp-relay: the processes of codex-acp run in relays (acp_relay.rs), which run in this process, in
    /// `relays`, keeping `keep` bytes of updates while gasho-daemon is away.
    relayed: bool,
    relays: PathBuf,
    keep: Option<u64>,
    /// With the keys that the orchestration tools are given with (AgyOptions::screen_keys).
    keyed: bool,
    /// What the sandbox of the sessions is probed with (AgyOptions::sandbox_probe), as on Linux.
    sandbox: Option<Sandbox>,
}

impl Setup {
    fn new() -> Setup {
        // Under /tmp: the relays' sockets are in it, and the temporary folder of macOS is too deep for their paths.
        let dir = tempfile::Builder::new()
            .prefix("gc")
            .tempdir_in(gasho_os::fs::short_temp())
            .unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir(&cwd).unwrap();
        let mut s = Setup {
            cwd: gasho_os::fs::real_path(&cwd).unwrap().to_string_lossy().into_owned(),
            file: dir.path().join("codex-acp-sessions.json"),
            _dir: dir,
            acp: FakeCodexAcp::new(),
            sessions: AgySessions::new(blank()),
            events: Arc::default(),
            appended: Arc::default(),
            starts: Arc::default(),
            relayed: false,
            relays: PathBuf::new(),
            keep: None,
            keyed: false,
            sandbox: None,
        };
        s.relays = s._dir.path().join("acp-relays").join("codex");
        s.sessions = s.make();
        s
    }

    /// The same, with the setting acp-relay on, keeping `keep` bytes (else as much as gasho-daemon does).
    fn relayed(keep: Option<u64>) -> Setup {
        let mut s = Setup::new();
        s.relayed = true;
        s.keep = keep;
        s.sessions = s.make();
        s
    }

    fn relay_set(&self) -> Relays {
        let acp = self.acp.clone();
        let process = Arc::new(move |cfg: &crate::acp_relay::RelayConfig| {
            acp.process(cfg.env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        });
        let mut r = Relays::new(
            self.relays.clone(),
            fake_launch_of(process, Arc::new(Mutex::new(Speaks::this()))),
        );
        if let Some(k) = self.keep {
            r = r.keeping(k);
        }
        r
    }

    /// The relays that run.
    fn running_relays(&self) -> Vec<String> {
        self.relay_set().names()
    }

    /// gasho-daemon ends (as it does to be updated or stopped by the service), and starts again with what it kept.
    async fn restart(&mut self) {
        self.sessions.detach_all().await;
        self.sessions = self.make();
        self.sessions.load().await;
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
            screen_keys: self
                .keyed
                .then(|| Arc::new(crate::session_args::tests::OneKey::default()) as Arc<dyn ScreenKeys>),
            start: Arc::new(move |cwd, _chat, account, instructions, _read_only, handler| {
                starts
                    .lock()
                    .unwrap()
                    .push((cwd.into(), account.map(String::from), instructions.into()));
                Ok(acp.connect(handler))
            }),
            hook_on: Arc::new(|| false),
            describe: Arc::new(|_| Box::pin(async { Some(Folder::default()) })),
            changed: Arc::new(|| {}),
            event: Arc::new(move |e| events.lock().unwrap().push(e)),
            append: Arc::new(move |_, entries| appended.lock().unwrap().extend(entries)),
            turn: Arc::new(|_, _| {}),
            turn_ended: Arc::new(|_, _| {}),
            command: Arc::new(|_, _| {}),
            logged_out: Arc::new(|_| {}),
            models_changed: Arc::new(|| {}),
            relay: self.relayed.then(|| AgyRelay {
                relays: Arc::new(self.relay_set()),
                on: Arc::new(|| true),
                // As gasho-daemon starts codex-acp: with the account's CODEX_HOME, and a chat's config in a chat's.
                command: Arc::new(|cwd: &str, chat: bool, account: Option<&str>, _: &str, _: bool| {
                    let home = vec![(
                        "CODEX_HOME".to_string(),
                        format!("/state/accounts/codex/{}", account.unwrap_or("home")),
                    )];
                    Ok(AgentCommand {
                        bin: "codex-acp".into(),
                        args: Vec::new(),
                        cwd: cwd.into(),
                        env: crate::daemon::antigravity::agent_env(
                            gasho_protocol::AgentKind::Codex,
                            Vec::new(),
                            &home,
                            chat,
                            false,
                        ),
                    })
                }),
            }),
            resolve_account: None,
            sandbox_probe: self.sandbox.as_ref().map(Sandbox::probe),
        })
    }

    async fn launch(&self) -> String {
        self.launch_as(None).await
    }

    async fn launch_as(&self, account: Option<&str>) -> String {
        self.launch_with(account, false).await
    }

    /// A session, or a chat when `chat`.
    async fn launch_with(&self, account: Option<&str>, chat: bool) -> String {
        self.sessions
            .start(
                &self.cwd,
                None,
                None,
                None,
                None,
                None,
                chat,
                &StartOptions::default(),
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
                    TranscriptBlock::Text { text, .. } => Some((role, text)),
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
        start: Arc::new(|_, _, _, _, _, _| Err("none".into())),
        hook_on: Arc::new(|| false),
        describe: Arc::new(|_| Box::pin(async { None })),
        changed: Arc::new(|| {}),
        event: Arc::new(|_| {}),
        append: Arc::new(|_, _| {}),
        turn: Arc::new(|_, _| {}),
        turn_ended: Arc::new(|_, _| {}),
        command: Arc::new(|_, _| {}),
        logged_out: Arc::new(|_| {}),
        models_changed: Arc::new(|| {}),
        relay: None,
        resolve_account: None,
        sandbox_probe: None,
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
        ..AgySwitch::default()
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
        .start(
            &s.cwd,
            None,
            None,
            None,
            Some(&defaults),
            None,
            false,
            &StartOptions::default(),
            None,
        )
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
        .start(
            &s.cwd,
            None,
            None,
            None,
            Some(&other),
            None,
            false,
            &StartOptions::default(),
            None,
        )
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
        .start(
            &s.cwd,
            None,
            None,
            None,
            Some(&defaults),
            None,
            false,
            &StartOptions::default(),
            None,
        )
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
            fast: None,
        },
        AgentModel {
            id: "gpt-5.1-mini".into(),
            name: "GPT-5.1-Mini".into(),
            efforts: vec!["medium".into(), "high".into()],
            default_effort: Some("medium".into()),
            fast: None,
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
        // As a card of Codex's: its command as it came, and what "from now on" allows.
        assert_eq!(asked.tool_name, "Bash");
        assert_eq!(asked.summary.as_deref(), Some("/bin/bash -lc 'touch x.txt'"));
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

// 4rtofl/Gasho.Daemon#500: as over the app-server, where Gasho's MCP server is given as approved.
#[tokio::test]
async fn with_the_orchestration_tools_a_call_of_gashos_mcp_server_is_allowed_once_and_another_servers_is_asked_for() {
    let mut s = Setup::new();
    s.keyed = true;
    s.sessions = s.make();
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    s.send(&id, "権限が要る gasho の道具（rawInput つき）").await;
    until(|| s.texts(&id).iter().any(|(_, t)| t == "答え：allow_once")).await;
    s.idle(&id).await;
    assert!(s.info(&id).permission_requests.is_none());
    assert!(!s.events().iter().any(|(e, _)| e == "Notification"));

    // The arguments of a call name no server.
    s.send(&id, "権限が要るほかの道具").await;
    let permission = s.waiting(&id).await;
    let asked = s.info(&id).permission_requests.unwrap()[0].clone();
    assert_eq!(asked.tool_name, "mcp__other__orchestration_delegate");
    assert_eq!(
        s.sessions.answer(&id, &permission, PermissionDecision::Deny, None),
        None
    );
    s.idle(&id).await;
}

// 4rtofl/Gasho.Daemon#500: the orchestration tools change nothing in a session started without them, also beside one
// that has them (one codex-acp runs both).
#[tokio::test]
async fn without_the_orchestration_tools_the_person_is_asked_about_a_call_of_gashos_mcp_server() {
    let mut s = Setup::new();
    s.keyed = true;
    s.sessions = s.make();
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    s.sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let id = s.launch().await;
    s.send(&id, "権限が要る gasho の道具").await;
    let permission = s.waiting(&id).await;
    let asked = s.info(&id).permission_requests.unwrap()[0].clone();
    assert_eq!(asked.tool_name, "mcp__gasho__orchestration_delegate");
    assert_eq!(
        s.sessions.answer(&id, &permission, PermissionDecision::Allow, None),
        None
    );
    until(|| s.texts(&id).iter().any(|(_, t)| t == "答え：allow_once")).await;
    s.idle(&id).await;
}

// 4rtofl/Gasho.Daemon#511
#[tokio::test]
async fn a_turn_that_codex_acp_ends_at_a_usage_limit_is_known_from_other_failures_until_the_next_one() {
    let s = Setup::new();
    let id = s.launch().await;
    let failures = || s.events().iter().filter(|(e, _)| e == "StopFailure").count();
    for (n, text, spent) in [(1, "混雑", false), (2, "上限", true)] {
        s.send(&id, text).await;
        until(|| failures() == n).await;
        assert_eq!(s.sessions.stopped_at_limit(&id).is_some(), spent, "{text}");
    }
    s.answered(&id, "続けて").await;
    assert_eq!(s.sessions.stopped_at_limit(&id), None);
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
            "このセッションの間、files の delete_file（引数によらず）",
        ),
        // Only always: it stays for the tool's calls to come, and the card says so.
        (
            "権限が要ること（MCP（ずっと））",
            "allow_always",
            "ずっと・すべての Codex で、files の delete_file（引数によらず）",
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

// ---- the cards of the permissions (4rtofl/Gasho.Daemon#680) ----

/// The card of the permission asked for as `text` is sent, answered "allow" afterwards.
async fn card_of_asked(s: &Setup, id: &str, text: &str) -> PermissionRequestInfo {
    s.send(id, text).await;
    let permission = s.waiting(id).await;
    let asked = s.info(id).permission_requests.unwrap()[0].clone();
    assert_eq!(
        s.sessions.answer(id, &permission, PermissionDecision::Allow, None),
        None
    );
    s.idle(id).await;
    asked
}

fn input_of(card: &PermissionRequestInfo) -> Value {
    serde_json::from_str(&card.input).unwrap_or_else(|e| panic!("{e}: {}", card.input))
}

#[tokio::test]
async fn an_mcp_tools_card_names_its_server_and_tool_with_its_arguments_also_for_a_subagent() {
    let s = Setup::new();
    let id = s.launch().await;
    for text in ["権限が要ること（MCP）", "サブエージェントが MCP を使う"] {
        let card = card_of_asked(&s, &id, text).await;
        assert_eq!(card.tool_name, "mcp__files__delete_file", "{text}");
        assert_eq!(input_of(&card), json!({ "path": "/w/a.txt", "force": true }), "{text}");
        assert_eq!(
            card.always.as_deref(),
            Some("このセッションの間、files の delete_file（引数によらず）"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn a_commands_card_has_the_command_as_it_came_and_its_folder_first() {
    let s = Setup::new();
    let id = s.launch().await;
    for text in ["権限が要ること", "権限が要ること（始まる前）"] {
        let card = card_of_asked(&s, &id, text).await;
        assert_eq!(card.tool_name, "Bash", "{text}");
        assert_eq!(
            card.input, "{\n  \"cwd\": \"/w\",\n  \"command\": \"/bin/bash -lc 'touch x.txt'\"\n}",
            "{text}"
        );
        assert_eq!(card.summary.as_deref(), Some("/bin/bash -lc 'touch x.txt'"), "{text}");
        assert_eq!(
            card.always.as_deref(),
            Some("このセッションの間、同じコマンド"),
            "{text}"
        );
    }
    let long = card_of_asked(&s, &id, "権限が要ること（長いコマンド）").await;
    assert!(long.input.starts_with("{\n  \"cwd\": \"/w\""), "{}", long.input);
}

#[tokio::test]
async fn a_file_changes_card_has_its_paths_and_diffs_and_allows_those_files_from_now_on() {
    let s = Setup::new();
    let id = s.launch().await;
    let card = card_of_asked(&s, &id, "権限が要ること（ファイル）").await;
    assert_eq!(card.tool_name, "apply_patch");
    assert_eq!(card.summary.as_deref(), Some("/w/a.rs, /w/b.rs"));
    for part in ["/w/a.rs", "/w/b.rs", "old line", "new line", "added line"] {
        assert!(card.input.contains(part), "{part}: {}", card.input);
    }
    assert_eq!(card.always.as_deref(), Some("このセッションの間、/w/a.rs, /w/b.rs"));
}

#[tokio::test]
async fn a_network_permissions_card_names_the_host_it_allows_from_now_on() {
    let s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "権限が要ること（ネットワーク）").await;
    let permission = s.waiting(&id).await;
    let card = s.info(&id).permission_requests.unwrap()[0].clone();
    assert_eq!(card.summary.as_deref(), Some("example.com への接続"));
    assert_eq!(card.always.as_deref(), Some("このセッションの間、example.com への接続"));
    assert!(card.input.contains("https://example.com"), "{}", card.input);
    assert_eq!(
        s.sessions.answer(&id, &permission, PermissionDecision::Always, None),
        None
    );
    until(|| s.texts(&id).iter().any(|(_, t)| t == "答え：allow_for_session")).await;
    s.idle(&id).await;
}

#[tokio::test]
async fn a_permission_whose_contents_are_not_known_says_so_and_offers_nothing_from_now_on() {
    let s = Setup::new();
    let id = s.launch().await;
    for text in [
        "権限が要ること（MCP、先の呼び出しなし）",
        "権限が要ること（MCP、終わった呼び出し）",
        "権限が要ること（ファイル、先の呼び出しなし）",
    ] {
        s.send(&id, text).await;
        let permission = s.waiting(&id).await;
        let card = s.info(&id).permission_requests.unwrap()[0].clone();
        assert_eq!(card.tool_name, "中身の分からない許可", "{text}");
        assert_eq!(card.always, None, "{text}");
        assert!(
            s.sessions
                .answer(&id, &permission, PermissionDecision::Always, None)
                .is_some()
        );
        assert_eq!(
            s.sessions.answer(&id, &permission, PermissionDecision::Allow, None),
            None
        );
        s.idle(&id).await;
    }
}

#[tokio::test]
async fn more_permissions_are_offered_from_now_on_only_when_the_card_shows_all_of_them() {
    let s = Setup::new();
    let id = s.launch().await;
    let card = card_of_asked(&s, &id, "権限が要る追加の権限").await;
    assert_eq!(card.tool_name, "Additional sandbox permissions");
    assert!(card.input.contains("/w/d"), "{}", card.input);
    assert_eq!(card.always.as_deref(), Some("このセッションの間、要求された権限"));
    let long = card_of_asked(&s, &id, "権限が要る追加の権限をたくさん").await;
    assert_eq!(long.always, None);
}

#[test]
fn what_is_kept_of_a_tool_call_is_bounded_and_keeps_what_names_it() {
    let arguments: serde_json::Map<String, Value> = (0..10_000)
        .map(|i| (format!("key{i}"), json!("あ".repeat(100))))
        .collect();
    let kept = keep_call(
        None,
        &json!({ "toolCallId": "1", "kind": "execute", "rawInput":
            { "server": "files", "tool": "write", "arguments": arguments },
            "content": [{ "type": "diff", "path": "/w/a", "newText": "x".repeat(1_000_000) }] }),
    );
    assert!(kept.to_string().len() < MAX_KEPT * 2, "{}", kept.to_string().len());
    // A later update that says nothing of them leaves them.
    let kept = keep_call(Some(kept), &json!({ "toolCallId": "1", "status": "in_progress" }));
    assert_eq!(kept["rawInput"]["server"], "files");
    assert_eq!(kept["rawInput"]["tool"], "write");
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
        json!(if cfg!(windows) {
            format!("file:///{}/%E3%83%A1%E3%83%A2%201.txt", s.cwd.replace('\\', "/"))
        } else {
            format!("file://{}/%E3%83%A1%E3%83%A2%201.txt", s.cwd)
        })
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
    let line = if cfg!(windows) {
        "(Get-Location).Path; echo おわり"
    } else {
        "pwd; echo おわり"
    };
    let bang = AgyInput {
        text: format!("!{line}"),
        shell: true,
        ..AgyInput::default()
    };
    assert!(s.sessions.input(&id, bang, &AgySwitch::default()).await.ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("<bash-stdout>"))).await;
    s.idle(&id).await;
    let texts = s.texts(&id);
    assert!(texts.contains(&(TranscriptEntryRole::User, format!("<bash-input>{line}</bash-input>"))));
    let end = if cfg!(windows) { "\r\n" } else { "\n" };
    let out = format!(
        "<bash-stdout>{}{end}おわり{end}</bash-stdout><bash-stderr></bash-stderr>",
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
        text.starts_with(&format!("<bash-input>{line}</bash-input>\n")),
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

// ---- 4rtofl/Gasho.Daemon#347: past conversations, opening again, forks, names, pages ----

/// Threads of Codex no session of Gasho has: started outside Gasho, or over the app-server (the same CODEX_HOME).
const OLD: &str = "019a0000-0000-7000-8000-000000000001";
const NAMED: &str = "019a0000-0000-7000-8000-000000000002";
const INSIDE: &str = "019a0000-0000-7000-8000-000000000003";

fn entry(role: TranscriptEntryRole, text: &str) -> TranscriptEntry {
    TranscriptEntry {
        blocks: vec![TranscriptBlock::Text {
            cards: None,
            text: text.into(),
        }],
        compaction: None,
        interrupted: None,
        is_sidechain: None,
        queued: None,
        role,
        stop_blocked: None,
        ts: None,
        uuid: text.into(),
    }
}

impl Setup {
    /// A folder inside the session's.
    fn inside(&self) -> String {
        let sub = format!("{}{}sub", self.cwd, std::path::MAIN_SEPARATOR);
        std::fs::create_dir_all(&sub).unwrap();
        sub
    }

    async fn answered(&self, id: &str, text: &str) {
        self.send(id, text).await;
        let reply = format!("応答：{text}");
        until(|| self.texts(id).iter().any(|(_, t)| t.starts_with(&reply))).await;
        self.idle(id).await;
    }

    fn said_by(&self, id: &str, role: TranscriptEntryRole) -> Vec<String> {
        self.texts(id)
            .into_iter()
            .filter(|(r, _)| *r == role)
            .map(|(_, t)| t)
            .collect()
    }
}

// 1
#[tokio::test]
async fn a_folders_past_conversations_are_read_from_session_list_by_its_folder_as_codexs_threads_are_listed() {
    let s = Setup::new();
    let open = s.launch().await;
    let inside = s.inside();
    s.acp.add_thread(
        OLD,
        &s.cwd,
        None,
        "2026-12-19T10:00:00Z",
        &[("user", "前の\n会話"), ("agent", "はい")],
    );
    s.acp.add_thread(
        NAMED,
        &s.cwd,
        Some("名前のある会話"),
        "2026-12-19T11:00:00Z",
        &[("user", "x"), ("agent", "y")],
    );
    s.acp.add_thread(
        INSIDE,
        &inside,
        Some("中の会話"),
        "2026-12-19T12:00:00Z",
        &[("user", "z")],
    );
    let past = s.sessions.history_as(&s.cwd, false, None).await;
    let listed: Vec<(String, Option<String>, i64)> = past
        .iter()
        .map(|c| (c.session_id.clone(), c.title.clone(), c.last_activity_at.0))
        .collect();
    // As Codex's threads are listed: the name, else the first message as one line; the time in ms.
    assert_eq!(
        listed,
        vec![
            (NAMED.to_string(), Some("名前のある会話".to_string()), 1_797_678_000_000),
            (OLD.to_string(), Some("前の 会話".to_string()), 1_797_674_400_000),
        ]
    );
    assert!(
        past.iter()
            .all(|c| c.agent == Some(gasho_protocol::AgentKind::Codex) && c.cwd == s.cwd)
    );
    // session/list is asked for the folder (its cwd), in the process the account's sessions run in.
    assert_eq!(s.acp.params("session/list")[0]["cwd"], json!(s.cwd));
    assert_eq!(s.acp.world.lock().unwrap().started, 1);
    // The session open in Gasho is listed among the sessions, not again here.
    assert!(past.iter().all(|c| c.session_id != open));

    // With the folders inside it: all of Codex's, those of the folder and inside it.
    let all = s.sessions.history_as(&s.cwd, true, None).await;
    let mut ids: Vec<String> = all.into_iter().map(|c| c.session_id).collect();
    ids.sort();
    assert_eq!(ids, vec![OLD, NAMED, INSIDE]);
    assert!(s.acp.params("session/list").last().unwrap().get("cwd").is_none());
}

// 2
#[tokio::test]
async fn a_past_conversation_opened_again_is_loaded_with_session_load_shows_what_was_said_and_goes_on() {
    let s = Setup::new();
    s.acp.add_thread(
        OLD,
        &s.cwd,
        Some("前の会話"),
        "2026-12-19T10:00:00Z",
        &[
            ("user", "一つめ"),
            ("agent", "答え一"),
            ("user", "二つめ"),
            ("agent", "答え二"),
        ],
    );
    s.sessions.history_as(&s.cwd, false, None).await;
    let id = s.sessions.reopen(OLD, &|_| false, None).await.unwrap();
    assert_eq!(id, OLD);
    let load = s.acp.params("session/load");
    assert_eq!(load.len(), 1);
    assert_eq!(load[0]["sessionId"], json!(OLD));
    assert_eq!(load[0]["cwd"], json!(s.cwd));
    let info = s.info(OLD);
    assert_eq!(info.name.as_deref(), Some("前の会話"));
    assert_eq!(info.agent, Some(gasho_protocol::AgentKind::Codex));
    use TranscriptEntryRole::{Assistant, User};
    assert_eq!(
        s.texts(OLD),
        vec![
            (User, "一つめ".to_string()),
            (Assistant, "答え一".to_string()),
            (User, "二つめ".to_string()),
            (Assistant, "答え二".to_string()),
        ]
    );
    // It goes on from there.
    s.answered(OLD, "三つめ").await;
    assert_eq!(s.said_by(OLD, User), vec!["一つめ", "二つめ", "三つめ"]);
    assert_eq!(s.acp.thread(OLD).unwrap().said.len(), 6);

    // One the last listing of the folder does not have is looked for among all of Codex's threads.
    let inside = s.inside();
    s.acp.add_thread(
        INSIDE,
        &inside,
        None,
        "2026-12-19T12:00:00Z",
        &[("user", "中で"), ("agent", "はい")],
    );
    let id = s.sessions.reopen(INSIDE, &|_| false, None).await.unwrap();
    assert_eq!(s.info(&id).cwd, inside);
    assert_eq!(s.said_by(&id, User), vec!["中で"]);
    // One Codex does not have is not found.
    let r = s
        .sessions
        .reopen("019a0000-0000-7000-8000-000000000099", &|_| false, None)
        .await;
    assert_eq!(r, Err(crate::history::NO_RECORD.to_string()));
}

// 3
#[tokio::test]
async fn a_fork_is_made_with_session_fork_at_the_end_of_the_last_turn_and_goes_on_from_there() {
    let s = Setup::new();
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.answered(&id, "二つめ").await;
    let fork = s.sessions.fork(&id, "調べのフォーク", None).await.unwrap();
    assert_ne!(fork, id);
    let p = &s.acp.params("session/fork")[0];
    assert_eq!(p["sessionId"], json!(id));
    // At the session cursor after its last turn: Codex cuts whole turns.
    assert_eq!(p["cursorId"], json!("after:turn-2"));
    assert_eq!(p["cwd"], json!(s.cwd));
    assert_eq!(p["systemPrompt"]["content"][0]["text"], json!("Gasho のルール"));
    // The copy has the conversation so far and its name, and runs in the same process.
    assert_eq!(s.info(&fork).name.as_deref(), Some("調べのフォーク"));
    assert_eq!(s.info(&fork).cwd, s.cwd);
    assert_eq!(s.texts(&fork), s.texts(&id));
    assert_eq!(s.acp.world.lock().unwrap().started, 1);
    // It goes on from there; the source goes on as it was.
    s.answered(&fork, "フォークで続き").await;
    assert_eq!(s.acp.params("session/prompt").last().unwrap()["sessionId"], json!(fork));
    assert_eq!(s.acp.thread(&fork).unwrap().said.len(), 6);
    assert_eq!(s.acp.thread(&id).unwrap().said.len(), 4);

    // While a turn runs, the fork is made at the end of the last turn that ended, without the turn going on.
    s.send(&id, "長く書いて").await;
    until(|| s.acp.params("session/prompt").len() == 4).await;
    let during = s.sessions.fork(&id, "途中のフォーク", None).await.unwrap();
    assert_eq!(s.acp.params("session/fork")[1]["cursorId"], json!("after:turn-2"));
    assert_eq!(s.said_by(&during, TranscriptEntryRole::User), vec!["一つめ", "二つめ"]);
    assert!(s.sessions.interrupt(&id).await.ok);
    s.idle(&id).await;

    // A hibernated session is forked too.
    s.sessions.hibernate_idle(0).await;
    let asleep = s.sessions.fork(&id, "眠りのフォーク", None).await.unwrap();
    assert_eq!(
        s.acp.world.lock().unwrap().forked.last(),
        Some(&(id.clone(), asleep.clone()))
    );
}

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn a_subtask_and_its_fork_are_put_in_the_mode_it_is_kept_to() {
    let s = Setup::new();
    let kept = Subtask {
        access: Access::Ask,
        isolation: Isolation::Worktree,
        foreign: false,
        elsewhere: false,
        base: Some("c0ffee".into()),
        commander: false,
    };
    let options = StartOptions {
        subtask: Some(kept.clone()),
        ..StartOptions::default()
    };
    let (id, warning) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(warning, None);
    let mode = |id: &str| s.acp.thread(id).unwrap().mode;
    assert_eq!(mode(&id).as_deref(), Some("read-only"));
    s.answered(&id, "一つめ").await;
    let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
    assert_eq!(mode(&fork).as_deref(), Some("read-only"));
    assert_eq!(s.sessions.subtask(&fork), Some(kept));
}

// 4
#[tokio::test]
async fn renaming_a_session_sends_session_set_title_and_the_past_conversations_have_the_name() {
    let s = Setup::new();
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    assert!(s.sessions.rename(&id, "調べもの").await.ok);
    assert_eq!(
        s.acp.params("session/set_title"),
        vec![json!({ "sessionId": id, "title": "調べもの" })]
    );
    assert_eq!(s.info(&id).name.as_deref(), Some("調べもの"));
    // Hibernated, it is renamed in Codex without being loaded.
    s.sessions.hibernate_idle(0).await;
    assert!(s.sessions.rename(&id, "調べもの 2").await.ok);
    assert_eq!(s.acp.params("session/set_title").len(), 2);
    assert!(s.acp.params("session/load").is_empty());
    assert_eq!(s.acp.thread(&id).unwrap().title.as_deref(), Some("調べもの 2"));
    // Once Gasho lets go of it, it is among the folder's past conversations under that name.
    assert!(s.sessions.remove(&id).await.ok);
    let past = s.sessions.history_as(&s.cwd, false, None).await;
    let listed = past.iter().find(|c| c.session_id == id).expect("listed");
    assert_eq!(listed.title.as_deref(), Some("調べもの 2"));
}

// 5
#[tokio::test]
async fn a_title_codex_acp_tells_names_the_session_as_codexs_thread_name_updated_does() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.on_test_update(
        &id,
        json!({ "sessionUpdate": "session_info_update", "title": "Codex の付けた題" }),
    );
    let info = s.info(&id);
    assert_eq!(info.name.as_deref(), Some("Codex の付けた題"));
    assert_eq!(info.title.as_deref(), Some("Codex の付けた題"));
    // Named so, it is not named again after its first message.
    s.answered(&id, "最初の発言").await;
    assert_eq!(s.info(&id).name.as_deref(), Some("Codex の付けた題"));
    // A blank title names nothing.
    s.sessions
        .on_test_update(&id, json!({ "sessionUpdate": "session_info_update", "title": "  " }));
    assert_eq!(s.info(&id).name.as_deref(), Some("Codex の付けた題"));
}

// 6
#[tokio::test]
async fn an_older_page_shows_the_turns_before_and_those_gasho_let_go_of_are_read_with_session_read() {
    let s = Setup::new();
    // A conversation kept whole: its older pages are Gasho's own record.
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.answered(&id, "二つめ").await;
    let (page, start, total, error) = s.sessions.read_page(&id, Some(2), 2).await;
    assert_eq!((start, total, error), (0, 4, None));
    assert_eq!(
        page[0].blocks,
        vec![TranscriptBlock::Text {
            cards: None,
            text: "一つめ".into()
        }]
    );
    assert!(s.acp.params("_session/read").is_empty());

    // A conversation longer than Gasho keeps: what it let go of is read with _session/read, once.
    let max = crate::antigravity::MAX_ENTRIES;
    let said: Vec<(&'static str, String)> = (0..max)
        .flat_map(|i| [("user", format!("質問{i}")), ("agent", format!("答え{i}"))])
        .collect();
    let said: Vec<(&'static str, &str)> = said.iter().map(|(r, t)| (*r, t.as_str())).collect();
    s.acp.add_thread(OLD, &s.cwd, None, "2026-12-19T10:00:00Z", &said);
    s.sessions.history_as(&s.cwd, false, None).await;
    s.sessions.reopen(OLD, &|_| false, None).await.unwrap();
    let (latest, start, total, error) = s.sessions.read_page(OLD, None, 10).await;
    assert_eq!(error, None);
    assert_eq!(total, 2 * max as i64);
    assert_eq!(start, total - 10);
    assert_eq!(
        latest.last().unwrap().blocks,
        vec![TranscriptBlock::Text {
            cards: None,
            text: format!("答え{}", max - 1)
        }]
    );
    let (first, start, _, _) = s.sessions.read_page(OLD, Some(2), 2).await;
    assert_eq!(start, 0);
    let texts: Vec<TranscriptBlock> = first.into_iter().flat_map(|e| e.blocks).collect();
    assert_eq!(
        texts,
        vec![
            TranscriptBlock::Text {
                cards: None,
                text: "質問0".into()
            },
            TranscriptBlock::Text {
                cards: None,
                text: "答え0".into()
            },
        ]
    );
    // Read without opening it (in a process of its own), and once.
    let read = s.acp.params("_session/read");
    assert_eq!(read.len(), 1);
    assert_eq!(read[0]["sessionId"], json!(OLD));
    s.sessions.read_page(OLD, Some(4), 2).await;
    assert_eq!(s.acp.params("_session/read").len(), 1);
    // The turns are those of the whole conversation, as the pages count them.
    let turns = s.sessions.turns(OLD).unwrap();
    assert_eq!(turns.len(), max);
    assert_eq!(turns[1].index.0, 2);
}

// 6, and for 4rtofl/Gasho.Daemon#350: a conversation read again without opening it
#[tokio::test]
async fn a_conversation_is_read_with_session_read_as_its_entries_without_opening_it() {
    let s = Setup::new();
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    // Open in Gasho's process: read in a process of its own (codex-acp refuses a read of a session open on the
    // connection).
    let read = s.sessions.read_conversation(&id).await.unwrap();
    let texts: Vec<(TranscriptEntryRole, Vec<TranscriptBlock>)> =
        read.into_iter().map(|e| (e.role, e.blocks)).collect();
    assert_eq!(
        texts,
        vec![
            (
                TranscriptEntryRole::User,
                vec![TranscriptBlock::Text {
                    cards: None,
                    text: "一つめ".into()
                }]
            ),
            (
                TranscriptEntryRole::Assistant,
                vec![TranscriptBlock::Text {
                    cards: None,
                    text: "応答：一つめ（text）".into()
                }]
            ),
        ]
    );
    assert_eq!(s.acp.params("_session/read").len(), 1);
    assert_eq!(s.acp.world.lock().unwrap().started, 2);
    // Its process ends with the read; the session's own conversation is as it was.
    until(|| s.acp.world.lock().unwrap().running == 1).await;
    assert_eq!(s.texts(&id).len(), 2);
    // One Codex does not have.
    assert!(
        s.sessions
            .read_conversation("019a0000-0000-7000-8000-000000000099")
            .await
            .is_err()
    );
}

// 7
#[tokio::test]
async fn a_conversation_that_went_on_elsewhere_is_caught_up_on_when_it_is_opened_again_with_nothing_twice() {
    let s = Setup::new();
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.sessions.hibernate_idle(0).await;
    // Gone on over Codex's app-server (or in Codex's own client) meanwhile.
    s.acp.said_elsewhere(&id, "よそで続けた", "よその答え");
    s.answered(&id, "三つめ").await;
    assert_eq!(
        s.said_by(&id, TranscriptEntryRole::User),
        vec!["一つめ", "よそで続けた", "三つめ"]
    );
    let answers = s.said_by(&id, TranscriptEntryRole::Assistant);
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert_eq!(answers[1], "よその答え");
}

// 7
#[test]
fn what_session_load_replays_after_gashos_record_is_added_and_nothing_twice() {
    use crate::antigravity::merge_replayed;
    use TranscriptEntryRole::{Assistant, User};
    // Gasho's record: the commands after "!" are its own entries, sent with the next message.
    let kept = vec![
        entry(User, "一つめ"),
        entry(Assistant, "答え一"),
        entry(User, "<bash-input>ls</bash-input>"),
        entry(User, "<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>"),
        entry(User, "二つめ"),
        entry(Assistant, "答え二"),
    ];
    let replayed = vec![
        entry(User, "一つめ"),
        entry(Assistant, "答え一"),
        entry(
            User,
            "<bash-input>ls</bash-input>\n<bash-stdout>a</bash-stdout><bash-stderr></bash-stderr>\n\n二つめ",
        ),
        entry(Assistant, "答え二"),
        entry(User, "三つめ"),
        entry(Assistant, "答え三"),
    ];
    // The turns after Gasho's record.
    assert_eq!(merge_replayed(&kept, 0, replayed.clone()), replayed[4..].to_vec());
    // Nothing kept (a past conversation opened again): all of it.
    assert_eq!(merge_replayed(&[], 0, replayed.clone()), replayed);
    // The messages Gasho let go of count: what it kept starts at its second.
    assert_eq!(merge_replayed(&kept[4..], 1, replayed.clone()), replayed[4..].to_vec());
    // Nothing after Gasho's record: nothing.
    assert!(merge_replayed(&kept, 0, replayed[..4].to_vec()).is_empty());
    // A tool's result is no message of the person's.
    let result = TranscriptEntry {
        blocks: vec![TranscriptBlock::ToolResult {
            content: "ok".into(),
            is_error: false,
            tool_use_id: Some("call_1".into()),
        }],
        ..entry(User, "result")
    };
    let mut with_result = replayed[..2].to_vec();
    with_result.push(result);
    assert!(merge_replayed(&kept[..2], 0, with_result).is_empty());
}

// ---- 4rtofl/Gasho.Daemon#350: in relays ----

/// What the session wrote, joined.
fn written(s: &Setup, id: &str) -> String {
    s.texts(id)
        .into_iter()
        .filter(|(r, _)| *r == TranscriptEntryRole::Assistant)
        .map(|(_, t)| t)
        .collect()
}

#[tokio::test]
async fn in_a_relay_a_session_of_codex_goes_on_with_its_turn_over_a_restart_of_gasho_daemon() {
    let mut s = Setup::relayed(None);
    let id = s.launch().await;
    // codex-acp runs as the relay's child, and gasho-daemon is connected to the relay.
    assert_eq!(s.running_relays().len(), 1);
    s.send(&id, "区切り").await;
    // What is being written is not in the record until it is flushed: the turn has begun once codex-acp has the prompt.
    until(|| s.acp.received("session/prompt").len() == 1).await;
    s.restart().await;
    assert!(s.info(&id).hibernation.is_none());
    // The turn goes on in the same process: what it wrote meanwhile and its end are in the conversation.
    s.acp.release();
    until(|| written(&s, &id).contains("書きおわり。")).await;
    s.idle(&id).await;
    assert!(s.events().iter().any(|(e, _)| e == "Stop"));
    assert_eq!(s.acp.world.lock().unwrap().started, 1);
    assert_eq!(s.acp.received("initialize").len(), 1);
    // The sessions started now run in the account's process, in the same relay.
    let other = s.launch().await;
    s.send(&other, "こんにちは").await;
    until(|| written(&s, &other).contains("応答：こんにちは")).await;
    assert_eq!(s.acp.world.lock().unwrap().started, 1);
    assert_eq!(s.running_relays().len(), 1);
}

#[tokio::test]
async fn in_a_relay_a_chat_of_codex_runs_in_a_relay_of_its_own_with_the_config_of_a_chat_and_goes_on_over_a_restart() {
    let mut s = Setup::relayed(None);
    let session = s.launch().await;
    let chat = s.launch_with(None, true).await;
    // The chats' process is another, in a relay of its own, given the config of a chat and the account's CODEX_HOME.
    assert_eq!(s.running_relays().len(), 2);
    let envs = s.acp.envs_of("initialize");
    let config = crate::chat::codex_acp_chat_env();
    assert_eq!(envs.iter().filter(|e| e.contains(&config)).count(), 1);
    assert!(
        envs.iter()
            .all(|e| e.contains(&("CODEX_HOME".into(), "/state/accounts/codex/home".into())))
    );
    s.send(&chat, "区切り").await;
    // What is being written is not in the record until it is flushed: the turn has begun once codex-acp has the prompt.
    until(|| s.acp.received("session/prompt").len() == 1).await;
    s.restart().await;
    s.acp.release();
    until(|| written(&s, &chat).contains("書きおわり。")).await;
    assert!(s.info(&session).hibernation.is_none());
    assert_eq!(s.acp.world.lock().unwrap().started, 2);
}

#[tokio::test]
async fn in_a_relay_past_what_it_keeps_the_last_turn_of_codex_is_read_again() {
    let mut s = Setup::relayed(Some(300));
    let id = s.launch().await;
    s.send(&id, "区切りたくさん").await;
    // What is being written is not in the record until it is flushed: the turn has begun once codex-acp has the prompt.
    until(|| s.acp.received("session/prompt").len() == 1).await;
    s.sessions.detach_all().await;
    // codex-acp writes much while gasho-daemon is away, more than the relay keeps, and ends its turn.
    s.acp.release();
    until(|| {
        s.acp.world.lock().unwrap().threads[&id]
            .said
            .iter()
            .any(|(_, t)| t.contains("書きおわり。"))
    })
    .await;
    s.sessions = s.make();
    s.sessions.load().await;
    // The turn is read again (codex-acp's _session/read), after a word of why: nothing is missing.
    until(|| {
        s.texts(&id)
            .iter()
            .any(|(_, t)| t == crate::antigravity::RELAY_READ_AGAIN)
    })
    .await;
    until(|| written(&s, &id).contains("出力49。")).await;
    assert!(!s.texts(&id).iter().any(|(_, t)| t == crate::antigravity::RELAY_GAP));
    assert_eq!(s.acp.received("_session/read").len(), 1);
    // What is read again goes after the person's last message, which is not added again (merge_replayed counts them).
    let said: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == TranscriptEntryRole::User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(said, ["区切りたくさん"]);
    // It is shown only: the hooks heard the turn as it went, and its end once, from session/prompt's answer.
    s.idle(&id).await;
    let stops = s.events().iter().filter(|(e, _)| e == "Stop").count();
    assert_eq!(stops, 1);
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ----

#[tokio::test]
async fn the_cards_of_a_conversation_are_read_from_what_codex_acp_plays_back_and_its_fork_has_them() {
    use crate::g2::tests::{BIKE, CHOOSE, cards_of, reply};
    let s = Setup::new();
    let checked = |id: &str, server: &str, source: &str| {
        json!({ "sessionUpdate": "tool_call", "toolCallId": id, "title": "g2_check", "kind": "other", "status": "completed",
            "rawInput": { "server": server, "tool": "g2_check", "arguments": { "source": source } } })
        .to_string()
    };
    let (own, other) = (checked("k1", "gasho", BIKE), checked("k2", "other", CHOOSE));
    let (placed, foreign) = (reply(BIKE), reply(CHOOSE));
    let first = format!("一つめ\n\n{}", crate::g2::simplify::note());
    s.acp.add_thread(
        OLD,
        &s.cwd,
        Some("前の会話"),
        "2026-12-19T10:00:00Z",
        &[
            ("user", &first),
            ("update", &own),
            ("update", &other),
            ("agent", &placed),
            ("user", "二つめ"),
            ("agent", &foreign),
        ],
    );
    s.sessions.history_as(&s.cwd, false, None).await;
    let id = s.sessions.reopen(OLD, &|_| false, None).await.unwrap();
    let sources = |id: &str| -> Vec<String> { s.entries(id).iter().flat_map(cards_of).map(|c| c.0).collect() };
    assert_eq!(sources(&id), [BIKE]);
    // What was told with a message is not shown as the person's.
    let by_person: Vec<String> = s
        .said_by(&id, TranscriptEntryRole::User)
        .into_iter()
        .filter(|t| !t.starts_with("tool_result"))
        .collect();
    assert_eq!(by_person, ["一つめ", "二つめ"]);
    let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
    assert_eq!(sources(&fork), [BIKE]);
}

#[tokio::test]
async fn while_replies_are_to_be_simple_a_note_goes_to_codex_acp_after_the_message() {
    let s = Setup::new();
    let id = s.launch().await;
    let simply = AgyInput {
        simplify: Some(true),
        ..input("一つめ")
    };
    assert!(s.sessions.input(&id, simply, &AgySwitch::default()).await.ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：一つめ"))).await;
    s.idle(&id).await;
    let sent = last_prompt(&s.acp);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1]["text"], json!(crate::g2::simplify::note()));
    assert_eq!(s.said_by(&id, TranscriptEntryRole::User), ["一つめ"]);
    let off = AgyInput {
        simplify: Some(false),
        ..input("二つめ")
    };
    assert!(s.sessions.input(&id, off, &AgySwitch::default()).await.ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：二つめ"))).await;
    assert_eq!(last_prompt(&s.acp).len(), 1);
}

// 4rtofl/Gasho.Daemon#651
#[tokio::test]
async fn the_fork_of_a_session_over_codex_acp_in_the_gassho_mode_is_in_it_too() {
    let s = Setup::new();
    let id = s.launch().await;
    let on = AgyInput {
        gassho_mode: Some(true),
        ..input("一つめ")
    };
    let note = json!(crate::gassho_mode::note_on());
    assert!(s.sessions.input(&id, on, &AgySwitch::default()).await.ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：一つめ"))).await;
    s.idle(&id).await;
    assert_eq!(last_prompt(&s.acp)[1]["text"], note);
    let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
    assert_eq!(s.said_by(&fork, TranscriptEntryRole::User), ["一つめ"]);
    s.send(&fork, "二つめ").await;
    until(|| s.texts(&fork).iter().any(|(_, t)| t.starts_with("応答：二つめ"))).await;
    assert_eq!(last_prompt(&s.acp)[1]["text"], note);
}

// 4rtofl/Gasho.Daemon#530.
#[tokio::test]
async fn a_turn_of_codex_cut_with_gasho_daemon_is_told_once_however_often_it_starts_again() {
    let mut s = Setup::new();
    let id = s.launch().await;
    s.send(&id, "区切り").await;
    until(|| s.acp.received("session/prompt").len() == 1).await;
    for _ in 0..3 {
        s.restart().await;
        let cut = (TranscriptEntryRole::System, CODEX.turn_cut());
        assert_eq!(s.texts(&id).iter().filter(|t| **t == cut).count(), 1);
        assert_eq!(s.events().iter().filter(|(e, _)| e == "StopFailure").count(), 1);
    }
    assert_eq!(s.acp.received("session/prompt").len(), 1);
}

// ---- the permissions (session.setPermissions; 4rtofl/Gasho.Epic#1842) ----

/// The permission profile of the person's that the stand-in offers among the modes of Modes::Grouped.
const PROFILE: &str = "permission-profile:custom";

fn mode(id: &str, name: &str) -> ModeOption {
    ModeOption {
        id: id.into(),
        name: name.into(),
    }
}

fn offered(p: &SessionPermissions) -> Vec<&str> {
    let options = p.options.as_deref().unwrap_or_default();
    options.iter().map(|o| o.id.as_str()).collect()
}

#[test]
fn the_permissions_over_codex_acp_are_its_modes_from_the_narrowest_and_a_profile_of_the_persons_last() {
    for (mode, rank) in [
        ("read-only", Some(0)),
        ("default", Some(1)),
        ("workspace-write", Some(2)),
        ("agent", Some(3)),
        ("agent-full-access", Some(4)),
        ("full-access", Some(4)),
        (PROFILE, None),
        ("external-sandbox", None),
        ("", None),
    ] {
        assert_eq!(mode_rank(mode), rank, "{mode}");
    }
    let options = [
        mode("agent-full-access", "Full Access"),
        mode(PROFILE, "custom"),
        mode("read-only", "Read Only"),
        mode("workspace-write", ""),
    ];
    let p = permissions_of(Some("workspace-write"), &options, true);
    assert_eq!(
        offered(&p),
        ["read-only", "workspace-write", "agent-full-access", PROFILE]
    );
    let all = p.options.as_ref().unwrap();
    assert_eq!(
        (all[2].label.as_deref(), all[2].access, all[2].rank),
        (Some("Full Access"), PermissionAccess::Auto, Some(Int(4)))
    );
    // What a profile allows is not known: it has no rank, and is told as the narrowest.
    assert_eq!(
        (all[3].label.as_deref(), all[3].access, all[3].rank),
        (Some("custom"), PermissionAccess::Read, None)
    );
    assert_eq!(
        (p.current.as_deref(), p.access, p.rank, p.label),
        (Some("workspace-write"), PermissionAccess::Edit, Some(Int(2)), None)
    );
    // Not to be changed: told, and nothing is offered.
    let fixed = permissions_of(Some("read-only"), &options, false);
    assert_eq!((fixed.options, fixed.label.as_deref()), (None, Some("Read Only")));
    assert_eq!(permissions_of(Some("agent"), &[], true).options, None);
}

#[test]
fn a_mode_narrows_or_widens_another_only_when_that_is_known() {
    for (now, then, narrower, wider) in [
        ("agent", "read-only", true, false),
        ("agent-full-access", "agent", true, false),
        ("agent", "agent", false, false),
        ("agent-full-access", "full-access", false, false),
        ("read-only", "agent", false, true),
        ("agent", "agent-full-access", false, true),
        // Whatever a profile allows, it is no less than reading.
        ("read-only", PROFILE, false, true),
        ("agent", PROFILE, false, false),
        (PROFILE, "agent-full-access", false, false),
        (PROFILE, "read-only", false, false),
        (PROFILE, PROFILE, false, false),
    ] {
        assert_eq!(narrows(Some(now), then), narrower, "{now} {then}");
        assert_eq!(widens(now, then), wider, "{now} {then}");
    }
    assert!(!narrows(None, "read-only"));
}

impl Setup {
    /// With the modes of `modes`.
    fn offering(modes: Modes) -> Setup {
        let s = Setup::new();
        s.acp.world.lock().unwrap().modes = modes;
        s
    }

    fn permissions(&self, id: &str) -> SessionPermissions {
        self.info(id).permissions.unwrap()
    }

    fn current(&self, id: &str) -> Option<String> {
        self.permissions(id).current
    }

    async fn permit(&self, id: &str, permission: &str) {
        let r = self.sessions.set_permissions(id, permission).await;
        assert!(r.ok && r.warning.is_none(), "{permission}: {r:?}");
    }

    /// Why it is not changed.
    async fn not_permitted(&self, id: &str, permission: &str) -> String {
        let r = self.sessions.set_permissions(id, permission).await;
        assert!(!r.ok, "{permission}: {r:?}");
        r.error.unwrap()
    }

    /// The mode codex-acp has the session in.
    fn mode(&self, id: &str) -> Option<String> {
        self.acp.thread(id).unwrap().mode
    }

    /// The modes it was asked to put a session in, and the prompts it was sent, in order.
    fn asked(&self) -> Vec<String> {
        let w = self.acp.world.lock().unwrap();
        let word = |m: &Value| match m["method"].as_str()? {
            "session/prompt" => Some("prompt".to_string()),
            "session/set_config_option" if m["params"]["configId"] == "mode" => {
                m["params"]["value"].as_str().map(String::from)
            }
            _ => None,
        };
        w.received.iter().filter_map(word).collect()
    }

    /// Another client puts the session in `mode`, which codex-acp tells in an update of `kind`.
    fn put_elsewhere(&self, id: &str, mode: &str, kind: &str) {
        let config = self.acp.put_elsewhere(id, mode);
        let update = match kind {
            "current_mode_update" => json!({ "sessionUpdate": kind, "currentModeId": mode }),
            _ => json!({ "sessionUpdate": kind, "configOptions": config }),
        };
        self.sessions.on_test_update(id, update);
    }

    fn refuse_mode(&self, mode: Option<&str>) {
        self.acp.world.lock().unwrap().refuse_mode = mode.map(String::from);
    }

    async fn plan(&self, id: &str, on: bool, text: &str) {
        let switch = AgySwitch {
            plan: Some(on),
            ..AgySwitch::default()
        };
        let r = self.sessions.input(id, input(text), &switch).await;
        assert!(r.ok && r.unapplied.is_none(), "{r:?}");
        let reply = format!("応答：{text}");
        until(|| self.texts(id).iter().any(|(_, t)| t.starts_with(&reply))).await;
        self.idle(id).await;
    }

    /// What is kept of the session in the file.
    fn kept(&self, id: &str) -> Value {
        let all: Value = serde_json::from_str(&std::fs::read_to_string(&self.file).unwrap()).unwrap();
        let all = all.as_array().unwrap();
        all.iter().find(|s| s["sessionId"] == id).cloned().unwrap()
    }

    /// The file cannot be written while this folder is where it is written first.
    async fn in_the_way(&self) -> PathBuf {
        let dir = self.file.with_extension("json.tmp");
        // Once what is being written is.
        until(|| std::fs::create_dir(&dir).is_ok()).await;
        dir
    }
}

// 3
#[tokio::test]
async fn the_permissions_of_a_session_over_codex_acp_are_changed_to_any_it_offers_and_its_conversation_goes_on() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    let p = s.permissions(&id);
    assert_eq!(
        offered(&p),
        ["read-only", "workspace-write", "agent", "agent-full-access", PROFILE]
    );
    assert_eq!(
        (p.current.as_deref(), p.label.as_deref(), p.access),
        (Some("agent"), Some("Auto review"), PermissionAccess::Edit)
    );
    for (permission, access) in [
        ("workspace-write", Access::Edit),
        ("agent-full-access", Access::Auto),
        ("read-only", Access::Read),
        (PROFILE, Access::Read),
    ] {
        s.permit(&id, permission).await;
        assert_eq!(
            s.acp.params("session/set_config_option").last(),
            Some(&json!({ "sessionId": id, "configId": "mode", "value": permission }))
        );
        assert_eq!(s.mode(&id).as_deref(), Some(permission));
        assert_eq!(s.current(&id).as_deref(), Some(permission));
        assert_eq!(s.sessions.access(&id), access, "{permission}");
        assert_eq!(s.kept(&id)["chosenMode"], permission);
    }
    s.answered(&id, "二つめ").await;
    assert_eq!(s.said_by(&id, TranscriptEntryRole::User), ["一つめ", "二つめ"]);
    assert_eq!(s.acp.params("session/new").len(), 1);
    assert!(s.acp.params("session/load").is_empty());
}

// 4
#[tokio::test]
async fn a_permission_codex_acp_does_not_offer_the_session_is_refused_and_it_is_asked_nothing() {
    let s = Setup::offering(Modes::WithPlan);
    let id = s.launch().await;
    for wrong in ["workspace-write", "plan", "full-access", PROFILE, "Agent", "agent ", ""] {
        assert_eq!(s.not_permitted(&id, wrong).await, NOT_OFFERED, "{wrong}");
    }
    assert!(!offered(&s.permissions(&id)).contains(&"plan"));
    assert_eq!(
        s.not_permitted("019b0000-0000-7000-8000-999999999999", "read-only")
            .await,
        crate::antigravity::NO_SESSION
    );
    assert!(s.asked().is_empty());
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
}

// 4
#[tokio::test]
async fn the_permissions_of_a_chat_and_of_a_subtask_over_codex_acp_show_but_are_not_changed() {
    let s = Setup::offering(Modes::Grouped);
    let chat = s.launch_with(None, true).await;
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Ask,
            isolation: Isolation::Worktree,
            foreign: false,
            elsewhere: false,
            base: Some("c0ffee".into()),
            commander: false,
        }),
        ..StartOptions::default()
    };
    let (subtask, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let asked = s.asked();
    for (id, why) in [(&chat, OF_CHAT), (&subtask, OF_SUBTASK)] {
        let p = s.permissions(id);
        assert!(p.current.is_some() && p.options.is_none(), "{p:?}");
        assert_eq!(s.not_permitted(id, "read-only").await, why);
        assert_eq!(s.not_permitted(id, "agent-full-access").await, why);
    }
    assert_eq!(s.asked(), asked);
}

// 3
#[tokio::test]
async fn plan_and_the_permissions_of_a_session_over_codex_acp_leave_each_other_as_they_are() {
    let mut s = Setup::offering(Modes::Grouped);
    s.acp.world.lock().unwrap().forgets_modes = true;
    let id = s.launch().await;
    let plans = |s: &Setup, id: &str| (s.acp.thread(id).unwrap().plan, s.info(id).plan);
    s.plan(&id, true, "計画して").await;
    assert_eq!(plans(&s, &id), (true, Some(true)));
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    // Changed in Plan: at once, and it stays in Plan.
    s.permit(&id, "workspace-write").await;
    assert_eq!(s.mode(&id).as_deref(), Some("workspace-write"));
    assert_eq!(plans(&s, &id), (true, Some(true)));
    // Both are there again once it is opened again, also by a gasho-daemon that started again.
    s.sessions.hibernate_idle(0).await;
    s.answered(&id, "続けて").await;
    assert_eq!(s.mode(&id).as_deref(), Some("workspace-write"));
    assert_eq!(plans(&s, &id), (true, Some(true)));
    s.restart().await;
    s.answered(&id, "まだ続けて").await;
    assert_eq!(s.mode(&id).as_deref(), Some("workspace-write"));
    assert_eq!(plans(&s, &id), (true, Some(true)));
    // Out of Plan, it is in what was chosen.
    s.plan(&id, false, "進めて").await;
    assert_eq!(plans(&s, &id), (false, None));
    assert_eq!(s.current(&id).as_deref(), Some("workspace-write"));
    assert_eq!(s.mode(&id).as_deref(), Some("workspace-write"));
}

// 3
#[tokio::test]
async fn permissions_chosen_while_plan_is_the_sessions_mode_go_before_those_it_had_once_it_leaves_plan() {
    let s = Setup::offering(Modes::WithPlan);
    let id = s.launch().await;
    s.plan(&id, true, "計画して").await;
    assert_eq!(s.mode(&id).as_deref(), Some("plan"));
    // What it goes back to shows, not Plan.
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    s.permit(&id, "read-only").await;
    assert_eq!(s.mode(&id).as_deref(), Some("plan"));
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    s.sessions.hibernate_idle(0).await;
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    s.answered(&id, "続けて").await;
    assert_eq!(s.mode(&id).as_deref(), Some("plan"));
    s.plan(&id, false, "進めて").await;
    assert_eq!(s.mode(&id).as_deref(), Some("read-only"));
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    // Codex leaves Plan by itself, for a mode of its own: what was chosen is set before the next input.
    s.plan(&id, true, "また計画して").await;
    s.sessions.on_test_update(
        &id,
        json!({ "sessionUpdate": "current_mode_update", "currentModeId": "agent" }),
    );
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    s.answered(&id, "まだ進めて").await;
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    let asked = s.asked();
    assert_eq!(asked[asked.len() - 2..], ["read-only", "prompt"]);
}

// 2
#[tokio::test]
async fn the_permissions_chosen_are_given_to_a_session_over_codex_acp_before_anything_is_sent_to_it_again() {
    let mut s = Setup::offering(Modes::Grouped);
    s.acp.world.lock().unwrap().forgets_modes = true;
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.permit(&id, PROFILE).await;
    s.sessions.hibernate_idle(0).await;
    // It shows what it goes on with, and what it can be changed to.
    assert_eq!(s.current(&id).as_deref(), Some(PROFILE));
    assert_eq!(offered(&s.permissions(&id)).len(), 5);
    s.answered(&id, "二つめ").await;
    assert_eq!(s.asked(), ["prompt", PROFILE, PROFILE, "prompt"]);
    s.restart().await;
    assert_eq!(s.current(&id).as_deref(), Some(PROFILE));
    assert_eq!(offered(&s.permissions(&id)).len(), 5);
    s.answered(&id, "三つめ").await;
    assert_eq!(s.asked()[4..], [PROFILE, "prompt"]);
    assert_eq!(s.mode(&id).as_deref(), Some(PROFILE));
}

// 2
#[tokio::test]
async fn a_session_over_codex_acp_that_cannot_be_given_its_permissions_is_not_opened_again_until_it_can() {
    let s = Setup::offering(Modes::Grouped);
    s.acp.world.lock().unwrap().forgets_modes = true;
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.permit(&id, "read-only").await;
    s.sessions.hibernate_idle(0).await;
    s.refuse_mode(Some("read-only"));
    let closed = s.acp.world.lock().unwrap().closed.len();
    s.send(&id, "二つめ").await;
    until(|| s.info(&id).resume_error.is_some()).await;
    let why = s.info(&id).resume_error.unwrap();
    assert!(why.contains("選ばれている権限（read-only）"), "{why}");
    until(|| s.acp.world.lock().unwrap().closed.len() > closed).await;
    until(|| s.info(&id).hibernation == Some(SessionInfoHibernation::Hibernated)).await;
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    assert_eq!(s.acp.params("session/prompt").len(), 1);
    // What was said waits, and is sent once it has them.
    s.refuse_mode(None);
    s.sessions.wake(&id);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：二つめ"))).await;
    assert_eq!(s.mode(&id).as_deref(), Some("read-only"));
    assert_eq!(s.info(&id).resume_error, None);
}

// 2
#[tokio::test]
async fn the_permissions_of_a_hibernated_session_over_codex_acp_are_changed_only_once_they_are_written() {
    let mut s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.sessions.hibernate_idle(0).await;
    s.permit(&id, "agent-full-access").await;
    assert_eq!(s.kept(&id)["chosenMode"], "agent-full-access");
    assert_eq!(s.sessions.access(&id), Access::Auto);
    let way = s.in_the_way().await;
    let why = s.not_permitted(&id, "read-only").await;
    assert!(why.contains("保存できなかったため"), "{why}");
    assert_eq!(s.current(&id).as_deref(), Some("agent-full-access"));
    assert_eq!(s.sessions.access(&id), Access::Auto);
    assert_eq!(s.kept(&id)["chosenMode"], "agent-full-access");
    std::fs::remove_dir(way).unwrap();
    s.permit(&id, "read-only").await;
    assert_eq!(s.sessions.access(&id), Access::Read);
    // Nothing was asked of codex-acp yet.
    assert_eq!(s.asked(), ["prompt"]);
    s.restart().await;
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    s.answered(&id, "二つめ").await;
    assert_eq!(s.asked(), ["prompt", "read-only", "prompt"]);
}

// 2
#[tokio::test]
async fn permissions_that_hold_but_could_not_be_written_are_said_to_be_so() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    let way = s.in_the_way().await;
    let r = s.sessions.set_permissions(&id, "read-only").await;
    assert!(r.ok, "{r:?}");
    assert!(r.warning.unwrap().contains("保存できませんでした"));
    assert_eq!(s.mode(&id).as_deref(), Some("read-only"));
    std::fs::remove_dir(way).unwrap();
}

// 2, 3
#[tokio::test]
async fn the_fork_of_a_session_over_codex_acp_has_its_permissions_or_is_not_made() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    // Nothing chosen: the copy is in the mode codex-acp makes it in.
    let plain = s.sessions.fork(&id, "そのまま", None).await.unwrap();
    assert_eq!(s.mode(&plain), None);
    for permission in [PROFILE, "read-only"] {
        s.permit(&id, permission).await;
        let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
        assert_eq!(s.mode(&fork).as_deref(), Some(permission));
        assert_eq!(s.current(&fork).as_deref(), Some(permission));
        // As chosen for the copy: it is given them again too.
        assert_eq!(s.kept(&fork)["chosenMode"], permission);
    }
    let sessions = s.sessions.sessions().len();
    s.refuse_mode(Some("read-only"));
    let why = s.sessions.fork(&id, "写し", None).await.unwrap_err();
    assert!(crate::util::shown(&why).contains("フォークしていません"), "{why}");
    assert_eq!(s.sessions.sessions().len(), sessions);
    let (_, made) = s.acp.world.lock().unwrap().forked.last().cloned().unwrap();
    assert!(s.acp.world.lock().unwrap().closed.contains(&made));
    // The session itself goes on.
    s.answered(&id, "二つめ").await;
}

// 2
#[tokio::test]
async fn an_input_waits_for_the_permissions_of_the_session_over_codex_acp_that_are_being_changed() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    s.acp.world.lock().unwrap().mode_gate = Some(gate.clone());
    let change = {
        let (sessions, id) = (s.sessions.clone(), id.clone());
        tokio::spawn(async move { sessions.set_permissions(&id, "read-only").await })
    };
    until(|| s.asked() == ["read-only"]).await;
    let said = {
        let (sessions, id) = (s.sessions.clone(), id.clone());
        tokio::spawn(async move { sessions.input(&id, input("一つめ"), &AgySwitch::default()).await })
    };
    until(|| s.info(&id).pending_inputs.is_some()).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(s.asked(), ["read-only"], "it was sent before it was narrowed");
    gate.notify_one();
    assert!(change.await.unwrap().ok);
    assert!(said.await.unwrap().ok);
    until(|| s.texts(&id).iter().any(|(_, t)| t.starts_with("応答：一つめ"))).await;
    assert_eq!(s.asked(), ["read-only", "prompt"]);
}

// 2
#[tokio::test]
async fn nothing_is_sent_to_a_session_over_codex_acp_that_was_to_be_narrowed_before_it_is() {
    let mut s = Setup::relayed(None);
    s.acp.world.lock().unwrap().modes = Modes::Grouped;
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    // Widened in vain: it goes on as it was.
    s.refuse_mode(Some("agent-full-access"));
    let why = s.not_permitted(&id, "agent-full-access").await;
    assert!(why.contains("権限を変えられませんでした"), "{why}");
    s.answered(&id, "二つめ").await;
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    assert_eq!(s.acp.params("session/prompt").len(), 2);

    s.refuse_mode(Some("read-only"));
    s.not_permitted(&id, "read-only").await;
    // It shows what it has.
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    let refused = |s: &Setup| s.texts(&id).iter().filter(|(_, t)| t.contains(NOT_NARROWED)).count();
    s.send(&id, "三つめ").await;
    until(|| refused(&s) == 1).await;
    // Nor does the next gasho-daemon, which goes on with the session that runs in its relay.
    s.restart().await;
    assert!(s.info(&id).hibernation.is_none());
    s.send(&id, "四つめ").await;
    until(|| refused(&s) == 2).await;
    assert_eq!(s.acp.params("session/prompt").len(), 2);

    s.refuse_mode(None);
    s.answered(&id, "五つめ").await;
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    let asked = s.asked();
    assert_eq!(asked[asked.len() - 2..], ["read-only", "prompt"]);
}

// 2, 3
#[tokio::test]
async fn a_session_over_codex_acp_put_in_another_mode_elsewhere_is_not_put_back_in_one_that_goes_further() {
    for kind in ["current_mode_update", "config_option_update"] {
        let s = Setup::offering(Modes::Grouped);
        s.acp.world.lock().unwrap().forgets_modes = true;
        let id = s.launch().await;
        s.answered(&id, "一つめ").await;
        s.permit(&id, "agent-full-access").await;
        s.put_elsewhere(&id, "read-only", kind);
        assert_eq!(s.current(&id).as_deref(), Some("read-only"));
        // Written at once: a gasho-daemon that starts again reads it.
        until(|| s.kept(&id)["chosenMode"] == "read-only").await;
        s.sessions.hibernate_idle(0).await;
        assert_eq!(s.current(&id).as_deref(), Some("read-only"));
        assert_eq!(s.sessions.access(&id), Access::Read);
        s.answered(&id, "二つめ").await;
        assert_eq!(s.mode(&id).as_deref(), Some("read-only"), "{kind}");
        let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
        assert_eq!(s.mode(&fork).as_deref(), Some("read-only"), "{kind}");

        // Put in one that goes further, it has that until it is opened again.
        s.put_elsewhere(&id, "agent-full-access", kind);
        assert_eq!(s.current(&id).as_deref(), Some("agent-full-access"));
        s.sessions.hibernate_idle(0).await;
        s.answered(&id, "三つめ").await;
        assert_eq!(s.mode(&id).as_deref(), Some("read-only"), "{kind}");

        // Which of these goes further is not known: it stays in the one it was put in last.
        s.permit(&id, "agent").await;
        s.put_elsewhere(&id, PROFILE, kind);
        s.sessions.hibernate_idle(0).await;
        s.answered(&id, "四つめ").await;
        assert_eq!(s.mode(&id).as_deref(), Some(PROFILE), "{kind}");
    }
}

// 2
#[tokio::test]
async fn a_change_codex_acp_did_not_take_is_not_made_any_more_once_the_session_is_narrower_elsewhere() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.permit(&id, "agent-full-access").await;
    s.refuse_mode(Some("agent"));
    s.not_permitted(&id, "agent").await;
    s.put_elsewhere(&id, "read-only", "config_option_update");
    s.refuse_mode(None);
    s.answered(&id, "一つめ").await;
    assert_eq!(s.asked(), ["agent-full-access", "agent", "prompt"]);
    assert_eq!(s.mode(&id).as_deref(), Some("read-only"));
}

// 2, 3
#[tokio::test]
async fn what_codex_acp_tells_of_the_changes_made_here_leaves_what_was_chosen() {
    let s = Setup::offering(Modes::Grouped);
    {
        let mut w = s.acp.world.lock().unwrap();
        w.tells_options = true;
        w.forgets_modes = true;
    }
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    for permission in ["read-only", PROFILE, "agent", "read-only", "agent-full-access"] {
        s.permit(&id, permission).await;
        assert_eq!(s.current(&id).as_deref(), Some(permission));
        assert_eq!(s.kept(&id)["chosenMode"], permission);
    }
    s.plan(&id, true, "計画して").await;
    s.plan(&id, false, "進めて").await;
    assert_eq!(s.current(&id).as_deref(), Some("agent-full-access"));
    s.sessions.hibernate_idle(0).await;
    s.answered(&id, "二つめ").await;
    assert_eq!(s.mode(&id).as_deref(), Some("agent-full-access"));
    // The copy tells first of the mode it was made in.
    let fork = s.sessions.fork(&id, "写し", None).await.unwrap();
    assert_eq!(s.mode(&fork).as_deref(), Some("agent-full-access"));
    assert_eq!(s.current(&fork).as_deref(), Some("agent-full-access"));
    assert_eq!(s.kept(&fork)["chosenMode"], "agent-full-access");
}

// 2
#[tokio::test]
async fn the_fork_of_a_session_over_codex_acp_has_none_of_the_permissions_that_could_not_be_written() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.answered(&id, "一つめ").await;
    s.permit(&id, "read-only").await;
    s.sessions.hibernate_idle(0).await;
    let way = s.in_the_way().await;
    // Written only once it may be: the session is forked meanwhile.
    let saves = s.sessions.no_test_saves().await;
    let change = {
        let (sessions, id) = (s.sessions.clone(), id.clone());
        tokio::spawn(async move { sessions.set_permissions(&id, "agent-full-access").await })
    };
    until(|| s.sessions.test_permitting(&id)).await;
    let fork = {
        let (sessions, id) = (s.sessions.clone(), id.clone());
        tokio::spawn(async move { sessions.fork(&id, "写し", None).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // No one sees them before they are written.
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
    assert_eq!(s.sessions.access(&id), Access::Read);
    assert!(s.acp.params("session/fork").is_empty());
    drop(saves);
    assert!(!change.await.unwrap().ok);
    let fork = fork.await.unwrap().unwrap();
    assert_eq!(s.mode(&fork).as_deref(), Some("read-only"));
    for id in [&id, &fork] {
        assert_eq!(s.current(id).as_deref(), Some("read-only"));
        assert_eq!(s.sessions.access(id), Access::Read);
    }
    std::fs::remove_dir(way).unwrap();
}

// 2
#[tokio::test]
async fn a_mode_refused_to_a_session_whose_own_cannot_be_compared_with_it_is_not_asked_for_again() {
    let s = Setup::offering(Modes::Grouped);
    let id = s.launch().await;
    s.permit(&id, PROFILE).await;
    for permission in ["agent-full-access", "read-only"] {
        s.refuse_mode(Some(permission));
        let why = s.not_permitted(&id, permission).await;
        assert!(why.contains("権限を変えられませんでした"), "{why}");
        assert_eq!(s.kept(&id)["chosenMode"], PROFILE);
    }
    // codex-acp would take them now: it is not asked to, and the input is sent.
    s.refuse_mode(None);
    s.answered(&id, "一つめ").await;
    assert_eq!(s.asked(), [PROFILE, "agent-full-access", "read-only", "prompt"]);
    assert_eq!(s.mode(&id).as_deref(), Some(PROFILE));
}

// 2, 3
#[tokio::test]
async fn what_was_chosen_in_plan_is_asked_for_once_when_codex_leaves_plan_by_itself() {
    let s = Setup::offering(Modes::WithPlan);
    let id = s.launch().await;
    s.plan(&id, true, "計画して").await;
    s.permit(&id, "agent-full-access").await;
    // Back in the mode it had before Plan, it is to have what was chosen since. Refused, that is said once.
    s.refuse_mode(Some("agent-full-access"));
    s.put_elsewhere(&id, "agent", "current_mode_update");
    s.send(&id, "二つめ").await;
    let refused = || s.texts(&id).iter().filter(|(_, t)| t.contains(NOT_GIVEN)).count();
    until(|| refused() == 1).await;
    s.refuse_mode(None);
    s.answered(&id, "三つめ").await;
    assert_eq!(s.asked(), ["plan", "prompt", "agent-full-access", "prompt"]);
    assert_eq!(s.current(&id).as_deref(), Some("agent"));
    assert_eq!(refused(), 1);

    s.plan(&id, true, "また計画して").await;
    s.permit(&id, "agent-full-access").await;
    s.put_elsewhere(&id, "agent", "current_mode_update");
    s.answered(&id, "四つめ").await;
    assert_eq!(s.mode(&id).as_deref(), Some("agent-full-access"));
    // In a narrower one than it had before Plan, it stays.
    s.plan(&id, true, "もう一度計画して").await;
    s.put_elsewhere(&id, "read-only", "current_mode_update");
    s.answered(&id, "五つめ").await;
    assert_eq!(s.mode(&id).as_deref(), Some("read-only"));
    assert_eq!(s.current(&id).as_deref(), Some("read-only"));
}

// 2, 3
#[tokio::test]
async fn what_was_chosen_in_plan_is_still_to_be_set_when_the_mode_it_was_left_for_is_told_of_again() {
    for (then, asked, mode) in [
        ("agent", &["agent-full-access", "prompt"][..], "agent-full-access"),
        // Another mode than that is one it was put in elsewhere.
        ("read-only", &["prompt"], "read-only"),
    ] {
        let s = Setup::offering(Modes::WithPlan);
        let id = s.launch().await;
        s.plan(&id, true, "計画して").await;
        s.permit(&id, "agent-full-access").await;
        s.put_elsewhere(&id, "agent", "current_mode_update");
        s.put_elsewhere(&id, then, "config_option_update");
        s.put_elsewhere(&id, then, "current_mode_update");
        assert_eq!(s.current(&id).as_deref(), Some(then));
        s.answered(&id, "進めて").await;
        assert_eq!(s.asked()[2..], *asked, "{then}");
        assert_eq!(s.mode(&id).as_deref(), Some(mode));
        assert_eq!(s.current(&id).as_deref(), Some(mode));
    }
}

// 2, 3
#[tokio::test]
async fn a_session_first_seen_in_plan_is_not_widened_when_it_leaves_it_for_a_narrower_mode() {
    for (chosen, left_for, asked) in [
        ("agent-full-access", "read-only", &["prompt"][..]),
        // For one that goes further than what was chosen, it is narrowed.
        ("read-only", "agent", &["read-only", "prompt"]),
    ] {
        let s = Setup::offering(Modes::WithPlan);
        s.acp.add_thread(
            OLD,
            &s.cwd,
            None,
            "2026-12-19T10:00:00Z",
            &[("user", "前の会話"), ("agent", "はい")],
        );
        // What it was in before Plan, Gasho does not know.
        s.acp.put_elsewhere(OLD, "plan");
        s.sessions.history_as(&s.cwd, false, None).await;
        let id = s.sessions.reopen(OLD, &|_| false, None).await.unwrap();
        s.permit(&id, chosen).await;
        assert!(s.asked().is_empty());
        s.put_elsewhere(&id, left_for, "current_mode_update");
        s.answered(&id, "進めて").await;
        assert_eq!(s.asked(), asked, "{chosen}");
        assert_eq!(s.mode(&id).as_deref(), Some("read-only"), "{chosen}");
        assert_eq!(s.current(&id).as_deref(), Some("read-only"), "{chosen}");
    }
}

// ---- whether the sandbox starts (4rtofl/Gasho.Epic#1841) ----

const DENIED: &str = "bwrap: setting up uid map: Permission denied";

/// What a probe asked: (the sandbox_mode, the folder, the account).
type Asked = (&'static str, String, Option<String>);

/// A stand-in for `codex sandbox`: each probe waits until the test answers it.
#[derive(Clone, Default)]
struct Sandbox {
    /// The probes, in order, and how to answer those not answered yet.
    asked: Arc<Mutex<Vec<Asked>>>,
    answers: Arc<Mutex<Vec<Option<oneshot::Sender<Probed>>>>>,
}

impl Sandbox {
    fn probe(&self) -> SandboxProbe {
        let me = self.clone();
        Arc::new(move |mode: &'static str, cwd: &str, account: Option<&str>| {
            let (tx, rx) = oneshot::channel();
            me.answers.lock().unwrap().push(Some(tx));
            me.asked
                .lock()
                .unwrap()
                .push((mode, cwd.into(), account.map(String::from)));
            Box::pin(async move { rx.await.unwrap_or(Probed::Unknown) })
        })
    }

    fn modes(&self) -> Vec<&'static str> {
        self.asked.lock().unwrap().iter().map(|(m, _, _)| *m).collect()
    }

    /// The `n`-th probe (from 0) ends with `code`, having written `stderr`.
    fn ends(&self, n: usize, code: i32, stderr: &str) {
        let answer = self.answers.lock().unwrap()[n].take().unwrap();
        answer.send(Probed::of(code, stderr)).unwrap();
    }
}

fn probing() -> (Setup, Sandbox) {
    let mut s = Setup::new();
    let sandbox = Sandbox::default();
    s.sandbox = Some(sandbox.clone());
    s.sessions = s.make();
    (s, sandbox)
}

fn to_mode(s: &Setup, id: &str, mode: &str) {
    s.sessions.on_test_update(
        id,
        json!({ "sessionUpdate": "current_mode_update", "currentModeId": mode }),
    );
}

async fn pause() {
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
}

#[tokio::test]
async fn over_codex_acp_a_sandbox_that_does_not_start_shows_with_the_session_in_each_mode_with_one() {
    let (s, sandbox) = probing();
    // With "workspace-write" among its modes.
    s.acp.world.lock().unwrap().modes = Modes::Grouped;
    // The launch does not wait for the probe. codex-acp opens a session in "agent".
    let id = s.launch_as(Some("work")).await;
    until(|| sandbox.modes() == ["workspace-write"]).await;
    assert_eq!(
        sandbox.asked.lock().unwrap()[0],
        ("workspace-write", s.cwd.clone(), Some("work".into()))
    );
    assert_eq!(s.info(&id).sandbox_problem, None);
    sandbox.ends(0, 1, DENIED);
    until(|| s.info(&id).sandbox_problem.is_some()).await;
    assert_eq!(
        serde_json::to_value(s.info(&id)).unwrap()["sandboxProblem"],
        json!({ "kind": "bwrap", "detail": DENIED })
    );
    let setup = "error building bubblewrap command: /tmp/codex-1000 must have mode 0700";
    for (n, mode, asked) in [
        (1, "read-only", "read-only"),
        (2, "workspace-write", "workspace-write"),
        (3, "agent", "workspace-write"),
    ] {
        to_mode(&s, &id, mode);
        // Nothing is known of the sandbox of the mode yet.
        assert_eq!(s.info(&id).sandbox_problem, None, "{mode}");
        until(|| sandbox.modes().len() == n + 1).await;
        assert_eq!(sandbox.modes()[n], asked, "{mode}");
        sandbox.ends(n, 1, setup);
        until(|| s.info(&id).sandbox_problem.is_some()).await;
        let kind = s.info(&id).sandbox_problem.unwrap().kind;
        assert_eq!(kind, SandboxProblemKind::Setup, "{mode}");
    }
    // The mode is the person's: it is not changed for it.
    assert!(s.acp.params("session/set_config_option").is_empty());
}

#[tokio::test]
async fn over_codex_acp_a_sandbox_that_starts_or_of_which_nothing_is_told_shows_no_problem() {
    for (code, stderr) in [(0, DENIED), (1, "execvp /bin/true: No such file or directory"), (2, "")] {
        let (s, sandbox) = probing();
        let id = s.launch().await;
        until(|| sandbox.modes().len() == 1).await;
        sandbox.ends(0, code, stderr);
        pause().await;
        assert_eq!(s.info(&id).sandbox_problem, None, "{code} {stderr}");
    }
}

#[tokio::test]
async fn over_codex_acp_a_chat_is_not_probed_nor_a_session_with_full_access_whatever_an_older_probe_tells() {
    let (s, sandbox) = probing();
    let chat = s.launch_with(None, true).await;
    to_mode(&s, &chat, "read-only");
    pause().await;
    assert!(sandbox.modes().is_empty());

    let id = s.launch().await;
    until(|| sandbox.modes().len() == 1).await;
    // While it is probed.
    to_mode(&s, &id, "agent-full-access");
    sandbox.ends(0, 1, DENIED);
    pause().await;
    assert_eq!(s.info(&id).sandbox_problem, None);
    assert_eq!(sandbox.modes().len(), 1);
    // And once its problem shows.
    to_mode(&s, &id, "agent");
    until(|| sandbox.modes().len() == 2).await;
    sandbox.ends(1, 1, DENIED);
    until(|| s.info(&id).sandbox_problem.is_some()).await;
    to_mode(&s, &id, "agent-full-access");
    assert_eq!(s.info(&id).sandbox_problem, None);
    pause().await;
    assert_eq!(sandbox.modes().len(), 2);
}

#[tokio::test]
async fn over_codex_acp_only_the_newest_probe_tells_when_gasho_puts_a_session_in_another_mode() {
    let (s, sandbox) = probing();
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Ask,
            isolation: Isolation::Worktree,
            foreign: false,
            elsewhere: false,
            base: Some("c0ffee".into()),
            commander: false,
        }),
        ..StartOptions::default()
    };
    // Put in "read-only" as it starts: probed as its mode changes and as its start ends.
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    until(|| sandbox.modes() == ["read-only", "read-only"]).await;
    sandbox.ends(1, 0, "");
    sandbox.ends(0, 1, DENIED);
    pause().await;
    assert_eq!(s.info(&id).sandbox_problem, None);
}

#[tokio::test]
async fn over_codex_acp_a_hibernated_session_shows_no_problem_and_is_probed_again_once_it_is_back() {
    let (s, sandbox) = probing();
    let id = s.launch().await;
    until(|| sandbox.modes().len() == 1).await;
    sandbox.ends(0, 1, DENIED);
    until(|| s.info(&id).sandbox_problem.is_some()).await;
    s.sessions.hibernate_idle(0).await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(s.info(&id).sandbox_problem, None);

    s.sessions.wake(&id);
    until(|| sandbox.modes().len() == 2).await;
    s.sessions.hibernate_idle(0).await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    s.sessions.wake(&id);
    until(|| sandbox.modes().len() == 3).await;
    // The sandbox starts now; the probe from before the session hibernated tells nothing of it.
    sandbox.ends(2, 0, "");
    sandbox.ends(1, 1, DENIED);
    pause().await;
    assert_eq!(s.info(&id).sandbox_problem, None);
    assert_eq!(s.info(&id).hibernation, None);
}

#[tokio::test]
async fn over_codex_acp_a_session_that_goes_on_in_its_relay_is_probed_again_after_a_restart() {
    let mut s = Setup::relayed(None);
    let sandbox = Sandbox::default();
    s.sandbox = Some(sandbox.clone());
    s.sessions = s.make();
    let id = s.launch().await;
    until(|| sandbox.modes().len() == 1).await;
    sandbox.ends(0, 1, DENIED);
    until(|| s.info(&id).sandbox_problem.is_some()).await;
    s.restart().await;
    assert_eq!(s.info(&id).hibernation, None);
    until(|| sandbox.modes().len() == 2).await;
    assert_eq!(s.info(&id).sandbox_problem, None);
    sandbox.ends(1, 1, DENIED);
    until(|| s.info(&id).sandbox_problem.is_some()).await;
}

// ---- the sandbox of a session whose permissions are changed (4rtofl/Gasho.Epic#1841, 4rtofl/Gasho.Epic#1842) ----

#[tokio::test]
async fn over_codex_acp_full_access_ends_the_problem_of_the_sandbox_and_other_permissions_have_it_probed() {
    // It tells of the change before it answers, as 2.18.0 does, or only answers: it is probed once.
    for tells in [true, false] {
        let (s, sandbox) = probing();
        s.acp.world.lock().unwrap().tells_options = tells;
        let id = s.launch().await;
        until(|| sandbox.modes().len() == 1).await;
        sandbox.ends(0, 1, DENIED);
        until(|| s.info(&id).sandbox_problem.is_some()).await;
        s.permit(&id, "agent-full-access").await;
        assert_eq!(s.info(&id).sandbox_problem, None);
        s.permit(&id, "read-only").await;
        until(|| sandbox.modes().len() == 2).await;
        sandbox.ends(1, 1, DENIED);
        until(|| s.info(&id).sandbox_problem.is_some()).await;
        // What is still being probed as it goes without its sandbox tells nothing any more.
        s.permit(&id, "agent").await;
        assert_eq!(s.info(&id).sandbox_problem, None);
        until(|| sandbox.modes().len() == 3).await;
        s.permit(&id, "agent-full-access").await;
        sandbox.ends(2, 1, DENIED);
        pause().await;
        assert_eq!(s.info(&id).sandbox_problem, None);
        assert_eq!(
            sandbox.modes(),
            ["workspace-write", "read-only", "workspace-write"],
            "{tells}"
        );
    }
}

#[tokio::test]
async fn over_codex_acp_a_session_opened_again_is_probed_only_in_the_mode_chosen_for_it() {
    for (chosen, probed) in [("agent-full-access", None), ("read-only", Some("read-only"))] {
        let (s, sandbox) = probing();
        // Opened again, it is in "agent" until it is put in the one chosen.
        s.acp.world.lock().unwrap().forgets_modes = true;
        let id = s.launch().await;
        until(|| sandbox.modes().len() == 1).await;
        s.permit(&id, chosen).await;
        let before = 1 + usize::from(probed.is_some());
        until(|| sandbox.modes().len() == before).await;
        s.sessions.hibernate_idle(0).await;
        s.sessions.wake(&id);
        until(|| s.asked().len() == 2 && s.info(&id).hibernation.is_none()).await;
        until(|| probed.is_none() || sandbox.modes().len() > before).await;
        pause().await;
        let again = sandbox.modes().split_off(before);
        assert!(again.iter().all(|m| Some(*m) == probed), "{chosen} {again:?}");
        assert_eq!(again.is_empty(), probed.is_none(), "{chosen}");
        if probed.is_some() {
            sandbox.ends(before + again.len() - 1, 1, DENIED);
            until(|| s.info(&id).sandbox_problem.is_some()).await;
        }
        assert_eq!(s.info(&id).sandbox_problem.is_some(), probed.is_some(), "{chosen}");
    }
}
