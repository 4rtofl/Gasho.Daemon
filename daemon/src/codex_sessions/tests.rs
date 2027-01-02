// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's sessions, against a stand-in for its app-server on a Unix socket (codex-sessions.test.ts).
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    AgentDefault, BackgroundTaskKind, HookEvent, Int, PermissionDecision, SandboxProblem, SandboxProblemKind,
    SessionInfo, SessionInfoHibernation, SessionStatus, SwitchField, TranscriptBlock, TranscriptEntry, TranscriptTurn,
};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{CodexInput, CodexOptions, CodexSessions, Folder, NOTHING_SAID, TURN_CUT, name_line};
use crate::codex_permissions::{NOT_NARROWED, NOT_OFFERED, OF_CHAT, OF_SUBTASK};
use crate::codex_rpc::tests::{FakeAppServer, THREAD, until};
use crate::mcp::StartOptions;
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::tests::{went, went_without};
use crate::session_args::Tools;
use crate::util::now_ms;

/// The account a thread runs with when none is asked for.
const HOME: &str = "home";

/// An input of text only.
fn said(text: &str) -> CodexInput {
    CodexInput {
        text: text.into(),
        ..CodexInput::default()
    }
}

/// An input typed in Gasho's screen: a text that starts with "!" runs in the shell.
fn typed(text: &str) -> CodexInput {
    CodexInput {
        shell: true,
        ..said(text)
    }
}

/// What the folder reads as; held while `hold` is set (see drop_while_reading_the_folder).
#[derive(Default)]
struct FolderRead {
    hold: Mutex<Option<Arc<Notify>>>,
    reading: AtomicBool,
}

struct Setup {
    _dir: tempfile::TempDir,
    server: FakeAppServer,
    sessions: Arc<CodexSessions>,
    events: Arc<Mutex<Vec<HookEvent>>>,
    appended: Arc<Mutex<Vec<TranscriptEntry>>>,
    /// What each thread used per day, as last told.
    days: Arc<Mutex<IndexMap<String, IndexMap<String, i64>>>>,
    /// The commands the agent began to run: (the thread, the command).
    commands: Arc<Mutex<Vec<(String, String)>>>,
    /// The turns told as they began, and what the agent said last in the turns that ended.
    turns: Arc<Mutex<Vec<TranscriptTurn>>>,
    ended: Arc<Mutex<Vec<String>>>,
    file: PathBuf,
    folder: Arc<FolderRead>,
    /// Whether the threads started now are given the figures' tools.
    visuals: Arc<AtomicBool>,
    /// Whether they are given set_steps, likewise.
    steps: Arc<AtomicBool>,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let server = FakeAppServer::start(dir.path().join("s.sock"));
        let file = dir.path().join("codex-threads.json");
        let mut s = Setup {
            sessions: CodexSessions::new(options(Path::new(""), Path::new(""), &Default::default())),
            _dir: dir,
            server,
            events: Arc::default(),
            appended: Arc::default(),
            days: Arc::default(),
            commands: Arc::default(),
            turns: Arc::default(),
            ended: Arc::default(),
            file,
            folder: Arc::default(),
            visuals: Arc::default(),
            steps: Arc::default(),
        };
        s.sessions = s.make();
        s
    }

    fn make(&self) -> Arc<CodexSessions> {
        CodexSessions::new(self.options())
    }

    fn options(&self) -> CodexOptions {
        let mut o = options(&self.file, &self.server.socket, &self.folder);
        let events = self.events.clone();
        o.event = Arc::new(move |e| events.lock().unwrap().push(e));
        let appended = self.appended.clone();
        o.append = Arc::new(move |_, entries| appended.lock().unwrap().extend(entries));
        let days = self.days.clone();
        o.tokens = Arc::new(move |id, d| {
            days.lock().unwrap().insert(id, d);
        });
        let days = self.days.clone();
        o.counted_days = Arc::new(move |id| days.lock().unwrap().get(id).cloned().unwrap_or_default());
        let commands = self.commands.clone();
        o.command = Arc::new(move |id, c| commands.lock().unwrap().push((id.into(), c.into())));
        let (turns, ended) = (self.turns.clone(), self.ended.clone());
        o.turn = Arc::new(move |_, turn| turns.lock().unwrap().push(turn));
        o.turn_ended = Arc::new(move |_, reply| ended.lock().unwrap().push(reply));
        let (visuals, steps) = (self.visuals.clone(), self.steps.clone());
        o.mcp_tools = Arc::new(move || Tools {
            visuals: visuals.load(Ordering::SeqCst),
            steps: steps.load(Ordering::SeqCst),
            ..Tools::default()
        });
        o
    }

    fn info_of(s: &CodexSessions) -> SessionInfo {
        s.sessions().into_iter().next().expect("a session")
    }

    fn info(&self) -> SessionInfo {
        Setup::info_of(&self.sessions)
    }

    /// The status of the session; None while there is none, as until the file is read.
    fn status_of(s: &CodexSessions) -> Option<SessionStatus> {
        s.sessions().first().map(|s| s.status)
    }

    fn named(&self, event: &str) -> Vec<HookEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.event == event)
            .cloned()
            .collect()
    }

    /// The tokens told for the thread, all days together.
    fn counted(&self) -> Option<i64> {
        self.days.lock().unwrap().get(THREAD).map(|d| d.values().sum())
    }

    fn appended(&self) -> Vec<String> {
        self.appended.lock().unwrap().iter().map(|e| e.uuid.clone()).collect()
    }

    async fn launch(&self) {
        assert_eq!(
            self.sessions
                .launch(
                    "/work",
                    None,
                    None,
                    None,
                    None,
                    None,
                    false,
                    &StartOptions::default(),
                    None
                )
                .await
                .map(|l| l.thread_id)
                .as_deref(),
            Ok(THREAD)
        );
    }
}

fn options(file: &Path, socket: &Path, folder: &Arc<FolderRead>) -> CodexOptions {
    let socket = socket.to_string_lossy().into_owned();
    let folder = folder.clone();
    CodexOptions {
        file: file.to_path_buf(),
        version: "0.0.0".into(),
        instructions: Arc::new(|tools: Tools| {
            let mut rule = "RULE".to_string();
            if tools.visuals {
                rule.push_str("+VISUALS");
            }
            if tools.steps {
                rule.push_str("+STEPS");
            }
            if tools.orchestration {
                rule.push_str("+ORCHESTRATION");
            }
            rule
        }),
        mcp: Some(crate::session_args::GashoMcp {
            program: "/opt/gasho/current/gasho-daemon".into(),
            tools: Tools::default(),
            screen: None,
        }),
        mcp_tools: Arc::new(Tools::default),
        screen_keys: Some(Arc::new(crate::session_args::FakeKeys)),
        start_server: Arc::new(move |_| {
            let socket = socket.clone();
            Box::pin(async move { Ok(crate::codex::CodexServer { socket, started: false }) })
        }),
        stop_server: Arc::new(|_| Box::pin(async {})),
        started_before: Vec::new(),
        default_account: Arc::new(|| HOME.into()),
        describe: Arc::new(move |_| {
            let folder = folder.clone();
            Box::pin(async move {
                let hold = folder.hold.lock().unwrap().clone();
                if let Some(hold) = hold {
                    folder.reading.store(true, Ordering::SeqCst);
                    hold.notified().await;
                    return Some(Folder::default());
                }
                Some(Folder {
                    git_branch: Some("main".into()),
                    ..Folder::default()
                })
            })
        }),
        changed: Arc::new(|| {}),
        event: Arc::new(|_| {}),
        append: Arc::new(|_, _| {}),
        turn: Arc::new(|_, _| {}),
        turn_ended: Arc::new(|_, _| {}),
        command: Arc::new(|_, _| {}),
        models_changed: Arc::new(|| {}),
        tokens: Arc::new(|_, _| {}),
        counted_days: Arc::new(|_| IndexMap::new()),
        probe_sandbox: false,
        sandbox_probe_timeout: crate::codex_sandbox::RPC_PROBE_TIMEOUT,
    }
}

fn text_of_input(call: &Value) -> &str {
    call["input"][0]["text"].as_str().unwrap()
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

#[tokio::test]
async fn a_session_starts_with_its_folder_and_the_rule_and_shows_as_a_session_of_codex() {
    let t = Setup::new();
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                Some("調査"),
                None,
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    assert_eq!(t.server.called("config/read")[0], json!({ "cwd": "/work" }));
    assert_eq!(
        t.server.called("thread/start")[0],
        json!({ "cwd": "/work", "developerInstructions": "RULE" })
    );
    assert_eq!(
        t.server.called("thread/name/set")[0],
        json!({ "threadId": THREAD, "name": "調査" })
    );
    let s = t.info();
    let wire = serde_json::to_value(&s).unwrap();
    assert_eq!(wire["agent"], "codex");
    assert_eq!(s.status, SessionStatus::Idle);
    assert_eq!(s.managed, Some(true));
    assert_eq!(wire["rcMode"], "none");
    assert_eq!(s.model.as_deref(), Some("gpt-test"));
    assert_eq!(s.name.as_deref(), Some("調査"));
    assert_eq!(s.title.as_deref(), Some("調査"));
    assert_eq!(s.git_branch.as_deref(), Some("main"));
    assert_eq!(s.pid, None);
    assert_eq!(s.started_at.map(|a| a.0), Some(100_000));
}

#[tokio::test]
async fn the_rule_follows_the_persons_own_developer_instructions_which_the_threads_would_replace() {
    let t = Setup::new();
    t.server.handle("config/read", |_, _| {
        Ok(json!({ "config": { "developer_instructions": "日本語で答える。" }, "origins": {} }))
    });
    t.launch().await;
    assert_eq!(
        t.server.called("thread/start")[0]["developerInstructions"],
        "日本語で答える。\n\nRULE"
    );
}

#[tokio::test]
async fn a_thread_starts_without_the_rule_when_the_persons_config_cannot_be_read() {
    let t = Setup::new();
    t.server.handle("config/read", |_, _| Err("no config".into()));
    t.launch().await;
    assert_eq!(t.server.called("thread/start")[0], json!({ "cwd": "/work" }));
}

#[tokio::test]
async fn an_effort_level_the_model_codex_would_use_does_not_offer_starts_no_thread() {
    let t = Setup::new();
    // Two pages of models: Codex's default one, and another that offers more.
    t.server.handle("model/list", |p, _| {
        Ok(match p.get("cursor").and_then(Value::as_str) {
            None => json!({ "data": [
                { "id": "a", "model": "a", "isDefault": true, "supportedReasoningEfforts": [
                    { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "medium", "description": "" },
                ] },
            ], "nextCursor": "2" }),
            Some(_) => json!({ "data": [
                { "id": "b", "model": "b", "isDefault": false, "supportedReasoningEfforts": [
                    { "reasoningEffort": "low", "description": "" }, { "reasoningEffort": "ultra", "description": "" },
                ] },
                // Hidden: Gasho does not list it, so its levels are not taken either.
                { "id": "h", "model": "h", "hidden": true, "supportedReasoningEfforts": [
                    { "reasoningEffort": "xhigh", "description": "" },
                ] },
            ], "nextCursor": null }),
        })
    });
    // No model in the configuration: Codex's default one.
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": null } })));
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("ultra"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .map_err(|e| (crate::util::shown(&e), crate::util::kept(&e))),
        Err((
            "Codex（a）は Effort「ultra」を受け付けません。受け付けるのは low・medium です。".into(),
            "Codex（…）は Effort「ultra」を受け付けません。受け付けるのは … です。".into()
        ))
    );
    assert_eq!(t.server.called("config/read")[0], json!({ "cwd": "/work" }));
    // Read as the models Gasho lists are read (codex_map::models_of): without the hidden ones.
    assert_eq!(
        t.server.called("model/list")[..2],
        [json!({ "cursor": null }), json!({ "cursor": "2" })]
    );
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": "b" } })));
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("ultra"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    // A model model/list does not have: a level that some listed model offers.
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": "private" } })));
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("xhigh"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .map_err(|e| (crate::util::shown(&e), crate::util::kept(&e))),
        Err((
            "Codex（private）は Effort「xhigh」を受け付けません。受け付けるのは low・medium・ultra です。".into(),
            "Codex（…）は Effort「xhigh」を受け付けません。受け付けるのは … です。".into()
        ))
    );
    // A hidden model is as one model/list does not have.
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": "h" } })));
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("xhigh"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .map_err(|e| (crate::util::shown(&e), crate::util::kept(&e))),
        Err((
            "Codex（h）は Effort「xhigh」を受け付けません。受け付けるのは low・medium・ultra です。".into(),
            "Codex（…）は Effort「xhigh」を受け付けません。受け付けるのは … です。".into()
        ))
    );
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("medium"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    // config/read once a launch.
    assert_eq!(t.server.called("config/read").len(), 5);
    assert_eq!(
        t.server.called("thread/start"),
        [
            json!({ "cwd": "/work", "config": { "model_reasoning_effort": "ultra" }, "developerInstructions": "RULE" }),
            json!({ "cwd": "/work", "config": { "model_reasoning_effort": "medium" }, "developerInstructions": "RULE" }),
        ]
    );
}

#[tokio::test]
async fn an_effort_level_starts_no_thread_when_codex_cannot_tell_its_config_or_models() {
    let t = Setup::new();
    t.server.handle("config/read", |_, _| Err("method not found".into()));
    assert!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("low"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .is_err()
    );
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": null } })));
    t.server.handle("model/list", |_, _| Err("method not found".into()));
    assert!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("low"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .is_err()
    );
    // Pages without end: read up to MODEL_PAGES, as the models Gasho lists are.
    t.server.handle("model/list", |_, _| {
        Ok(
            json!({ "data": [{ "id": "a", "model": "a", "isDefault": true, "supportedReasoningEfforts": [
            { "reasoningEffort": "low", "description": "" },
        ] }], "nextCursor": "more" }),
        )
    });
    // Besides the models read when Codex is connected (see list_models).
    let before = t.server.called("model/list").len();
    assert_eq!(
        t.sessions
            .launch(
                "/work",
                None,
                Some("low"),
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    assert_eq!(t.server.called("model/list").len(), before + super::MODEL_PAGES);
    assert_eq!(
        t.server.called("thread/start"),
        [json!({ "cwd": "/work", "config": { "model_reasoning_effort": "low" }, "developerInstructions": "RULE" })]
    );
}

#[tokio::test]
async fn the_defaults_go_as_they_are_when_codex_cannot_say_what_it_offers() {
    let t = Setup::new();
    t.server.handle("model/list", |_, _| Err("no models".into()));
    t.server
        .handle("config/read", |_, _| Ok(json!({ "config": { "model": null } })));
    let defaults = AgentDefault {
        model: Some("gpt-x".into()),
        effort: Some("max".into()),
    };
    let started = t
        .sessions
        .launch(
            "/work",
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
    assert_eq!(started.warning, None);
    assert_eq!(
        t.server.called("thread/start"),
        [
            json!({ "cwd": "/work", "model": "gpt-x", "config": { "model_reasoning_effort": "max" }, "developerInstructions": "RULE" })
        ]
    );
}

#[tokio::test]
async fn a_threads_status_follows_what_codex_says_and_the_name_codex_gives_it_is_taken() {
    let t = Setup::new();
    t.launch().await;
    t.server.notify(
        "thread/status/changed",
        json!({ "status": { "type": "active", "activeFlags": ["waitingOnApproval"] } }),
    );
    until("waiting", 5000, || t.info().status == SessionStatus::Waiting).await;
    t.server
        .notify("thread/name/updated", json!({ "threadName": "テストの追加" }));
    until("named", 5000, || t.info().name.as_deref() == Some("テストの追加")).await;
    assert_eq!(t.info().title.as_deref(), Some("テストの追加"));
}

#[tokio::test]
async fn an_input_to_an_idle_session_starts_a_turn_while_it_works_inputs_wait_and_go_one_at_a_time() {
    let t = Setup::new();
    t.launch().await;
    let r = t.sessions.input(THREAD, said("1つ目")).await;
    assert_eq!((r.ok, r.queued), (true, Some(false)));
    assert_eq!(
        t.server.called("turn/start")[0]["input"],
        json!([{ "type": "text", "text": "1つ目", "text_elements": [] }])
    );
    assert_eq!(t.info().status, SessionStatus::Busy);

    assert_eq!(t.sessions.input(THREAD, said("2つ目")).await.queued, Some(true));
    assert_eq!(t.sessions.input(THREAD, said("3つ目")).await.queued, Some(true));
    assert_eq!(t.info().pending_inputs.map(|p| p.0), Some(2));
    assert_eq!(t.server.called("turn/start").len(), 1);

    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the second input", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "2つ目");
    until("one left", 5000, || t.info().pending_inputs.map(|p| p.0) == Some(1)).await;
    assert_eq!(t.server.called("turn/start").len(), 2);
}

/// An input of text which switches the thread to `model` and `effort`.
fn switching(text: &str, model: Option<&str>, effort: Option<&str>) -> CodexInput {
    CodexInput {
        model: model.map(String::from),
        effort: effort.map(String::from),
        ..said(text)
    }
}

/// Codex's list of models: two pages, as model/list gives them.
fn list_models(t: &Setup) {
    t.server.handle("model/list", |p, _| {
        Ok(if p["cursor"].is_null() {
            json!({ "data": [{ "id": "gpt-a", "model": "gpt-a", "displayName": "GPT-A",
                "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }] }],
                "nextCursor": "2" })
        } else {
            json!({ "data": [{ "id": "gpt-b", "model": "gpt-b", "displayName": "GPT-B",
                "supportedReasoningEfforts": [{ "reasoningEffort": "ultra" }], "defaultReasoningEffort": "ultra" }],
                "nextCursor": null })
        })
    });
}

#[tokio::test]
async fn an_input_switches_the_thread_to_a_model_and_effort_level_codex_lists_for_its_turn_and_the_next_ones() {
    let t = Setup::new();
    list_models(&t);
    t.server.handle("thread/start", |p, _| {
        let thread = json!({ "id": THREAD, "cwd": p["cwd"], "status": { "type": "idle" }, "name": null });
        Ok(json!({ "thread": thread, "model": "gpt-a", "reasoningEffort": "high" }))
    });
    t.launch().await;
    until("the models", 5000, || t.sessions.models().is_some_and(|m| m.len() == 2)).await;
    let s = t.info();
    assert_eq!(
        (s.model.as_deref(), s.agent_effort.as_deref()),
        (Some("gpt-a"), Some("high"))
    );

    // Not in the list, or not the model's: refused, and nothing is sent.
    let r = t.sessions.input(THREAD, switching("x", Some("gpt-z"), None)).await;
    assert_eq!(
        r.error.as_deref(),
        Some("このモデルは、この working server の Codex にありません。")
    );
    let r = t.sessions.input(THREAD, switching("x", None, Some("ultra"))).await;
    assert_eq!(r.error.as_deref(), Some("この Effort は、このモデルでは選べません。"));
    assert!(t.server.called("turn/start").is_empty());

    let r = t
        .sessions
        .input(THREAD, switching("切り替えて", Some("gpt-b"), Some("ultra")))
        .await;
    assert_eq!((r.ok, r.queued), (true, Some(false)));
    let call = &t.server.called("turn/start")[0];
    assert_eq!(
        (call["model"].clone(), call["effort"].clone()),
        (json!("gpt-b"), json!("ultra"))
    );
    let s = t.info();
    assert_eq!(
        (s.model.as_deref(), s.agent_effort.as_deref()),
        (Some("gpt-b"), Some("ultra"))
    );

    // While it works: the effort level is checked against the model of the input waiting before it.
    assert_eq!(
        t.sessions
            .input(THREAD, switching("戻して", Some("gpt-a"), None))
            .await
            .queued,
        Some(true)
    );
    assert_eq!(
        t.sessions
            .input(THREAD, switching("低く", None, Some("low")))
            .await
            .queued,
        Some(true)
    );
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the second input", 5000, || t.server.called("turn/start").len() == 2).await;
    let call = &t.server.called("turn/start")[1];
    assert_eq!((call["model"].clone(), call.get("effort")), (json!("gpt-a"), None));
}

#[tokio::test]
async fn a_codex_that_lists_no_models_switches_none() {
    let t = Setup::new();
    t.server.handle("model/list", |_, _| Err("method not found".into()));
    t.launch().await;
    until("model/list", 5000, || !t.server.called("model/list").is_empty()).await;
    pause(50).await;
    assert_eq!(t.sessions.models(), None);
    let r = t.sessions.input(THREAD, switching("x", Some("gpt-a"), None)).await;
    assert_eq!(
        r.error.as_deref(),
        Some("Codex のモデルの一覧を読めていないため、モデルと Effort を切り替えられません。")
    );
    let r = t.sessions.input(THREAD, said("x")).await;
    assert!(r.ok);
    assert_eq!(t.server.called("turn/start")[0].get("model"), None);
}

#[tokio::test]
async fn an_input_with_images_typed_while_the_session_works_waits_and_goes_with_its_images() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("作業して")).await;
    let with_images = CodexInput {
        text: "@/a/1-x.png\n@/a/2-notes.txt".into(),
        images: vec!["/a/1-x.png".into()],
        ..CodexInput::default()
    };
    assert_eq!(t.sessions.input(THREAD, with_images).await.queued, Some(true));
    let only_an_image = CodexInput {
        text: String::new(),
        images: vec!["/a/3-y.jpg".into()],
        ..CodexInput::default()
    };
    assert_eq!(t.sessions.input(THREAD, only_an_image).await.queued, Some(true));

    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the input with images", 5000, || {
        t.server.called("turn/start").len() == 2
    })
    .await;
    assert_eq!(
        t.server.called("turn/start")[1]["input"],
        json!([
            { "type": "text", "text": "@/a/1-x.png\n@/a/2-notes.txt", "text_elements": [] },
            { "type": "localImage", "path": "/a/1-x.png" },
        ])
    );
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the image alone", 5000, || t.server.called("turn/start").len() == 3).await;
    assert_eq!(
        t.server.called("turn/start")[2]["input"],
        json!([{ "type": "localImage", "path": "/a/3-y.jpg" }])
    );
}

#[tokio::test]
async fn an_input_that_codex_refuses_is_said_to_be_refused_and_does_not_wait() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("turn/start", |_, _| Err("thread is archived".into()));
    let r = t.sessions.input(THREAD, said("x")).await;
    assert!(!r.ok);
    assert!(r.error.unwrap().contains("thread is archived"));
    assert_eq!(t.info().pending_inputs, None);
}

// 4rtofl/Gasho.Daemon#637: an app-server may say what it was given in its error.
#[tokio::test]
async fn what_codex_says_of_an_input_it_refuses_is_on_stdout_and_to_the_person_and_not_in_the_files_of_the_log() {
    const TYPED: &str = "Merger with Northwind, to Codex";
    let t = Setup::new();
    t.launch().await;
    t.server.handle("turn/start", |p, _| {
        Err(format!("invalid input: {}", p["input"][0]["text"].as_str().unwrap()))
    });
    let r = t.sessions.input(THREAD, said(TYPED)).await;
    assert!(r.error.unwrap().contains(TYPED));
    let line = format!("Codex did not take the input for {THREAD} ");
    let shown = crate::util::shown_with(TYPED);
    assert!(shown.contains(&format!("{line}invalid input: {TYPED}")), "{shown:?}");
    assert_eq!(crate::util::kept_with(TYPED), Vec::<String>::new());
    // Which session, and that Codex answered with an error: its code.
    let kept = crate::util::kept_with(&line);
    assert!(kept.contains(&format!("{line}… (code -32600)")), "{kept:?}");
}

#[tokio::test]
async fn when_codex_refuses_a_waiting_input_the_inputs_after_it_are_still_sent() {
    let t = Setup::new();
    t.launch().await;
    for text in ["1つ目", "2つ目", "3つ目"] {
        t.sessions.input(THREAD, said(text)).await;
    }
    let refused = AtomicBool::new(false);
    t.server.handle("turn/start", move |_, _| {
        if refused.swap(true, Ordering::SeqCst) {
            Ok(json!({ "turn": { "id": "turn-3", "status": "inProgress" } }))
        } else {
            Err("too long".into())
        }
    });
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the third input", 5000, || t.server.called("turn/start").len() == 3).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[2]), "3つ目");
    until("nothing waits", 5000, || t.info().pending_inputs.is_none()).await;
    until("the failure", 5000, || !t.named("StopFailure").is_empty()).await;
    assert!(
        t.named("StopFailure")[0]
            .summary
            .as_deref()
            .unwrap()
            .contains("too long")
    );
}

#[tokio::test]
async fn when_a_turn_ends_before_turn_start_is_answered_the_input_waiting_behind_it_is_sent() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("turn/start", |_, f| {
        let id = format!("fast-{}", f.called("turn/start").len());
        f.notify(
            "thread/status/changed",
            json!({ "status": { "type": "active", "activeFlags": [] } }),
        );
        f.notify("turn/completed", json!({ "turn": { "id": id, "status": "completed" } }));
        f.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        Ok(json!({ "turn": { "id": id, "status": "completed" } }))
    });
    let (a, b) = tokio::join!(
        t.sessions.input(THREAD, said("1つ目")),
        t.sessions.input(THREAD, said("2つ目"))
    );
    assert!(a.ok && b.ok);
    until("the second input", 5000, || t.server.called("turn/start").len() == 2).await;
    until("nothing waits", 5000, || t.info().pending_inputs.is_none()).await;
    until("idle", 5000, || t.info().status == SessionStatus::Idle).await;
}

#[tokio::test]
async fn a_command_for_the_shell_and_compact_are_asked_of_codex_and_what_waits_behind_them_goes_once_their_turn_ends() {
    let t = Setup::new();
    t.launch().await;
    let r = t.sessions.input(THREAD, typed("!ls -la")).await;
    assert_eq!((r.ok, r.queued), (true, Some(false)));
    assert_eq!(
        t.server.called("thread/shellCommand"),
        [json!({ "threadId": THREAD, "command": "ls -la" })]
    );
    // Its turn is told only by turn/started, which has not come yet: what is sent next waits for it.
    assert_eq!(t.info().status, SessionStatus::Busy);
    assert_eq!(t.sessions.input(THREAD, typed("/compact")).await.queued, Some(true));
    assert_eq!(t.sessions.input(THREAD, typed("次")).await.queued, Some(true));

    let turn = |id: &str| {
        t.server.notify(
            "thread/status/changed",
            json!({ "status": { "type": "active", "activeFlags": [] } }),
        );
        t.server
            .notify("turn/started", json!({ "turn": { "id": id, "status": "inProgress" } }));
        t.server
            .notify("turn/completed", json!({ "turn": { "id": id, "status": "completed" } }));
        t.server
            .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    };
    turn("shell");
    until("the compaction", 5000, || {
        t.server.called("thread/compact/start").len() == 1
    })
    .await;
    assert_eq!(
        t.server.called("thread/compact/start")[0],
        json!({ "threadId": THREAD })
    );
    assert!(t.server.called("turn/start").is_empty());
    turn("compaction");
    until("the message", 5000, || t.server.called("turn/start").len() == 1).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "次");
    assert_eq!(t.server.called("thread/shellCommand").len(), 1);
}

#[tokio::test]
async fn when_the_turn_of_a_command_for_the_shell_ends_before_codex_answers_the_input_behind_it_is_sent() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("thread/shellCommand", |_, f| {
        f.notify(
            "thread/status/changed",
            json!({ "status": { "type": "active", "activeFlags": [] } }),
        );
        f.notify(
            "turn/started",
            json!({ "turn": { "id": "fast", "status": "inProgress" } }),
        );
        f.notify(
            "turn/completed",
            json!({ "turn": { "id": "fast", "status": "completed" } }),
        );
        f.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        Ok(json!({}))
    });
    let (a, b) = tokio::join!(
        t.sessions.input(THREAD, typed("!pwd")),
        t.sessions.input(THREAD, typed("次"))
    );
    assert!(a.ok && b.ok);
    until("the message", 5000, || t.server.called("turn/start").len() == 1).await;
    until("nothing waits", 5000, || t.info().pending_inputs.is_none()).await;
}

#[tokio::test]
async fn a_command_for_the_shell_or_a_compaction_whose_answer_is_lost_with_the_connection_is_not_sent_again() {
    for text in ["!git push", "/compact"] {
        let t = Setup::new();
        t.launch().await;
        let method = if text == "/compact" {
            "thread/compact/start"
        } else {
            "thread/shellCommand"
        };
        // Codex may have taken it: the connection ends before the answer.
        t.server.handle(method, |_, f| {
            f.drop_clients();
            Ok(json!({}))
        });
        let r = t.sessions.input(THREAD, typed(text)).await;
        assert!(!r.ok, "{text}");
        assert!(r.error.unwrap().contains("実行されたかどうか分かりません"), "{text}");
        assert_eq!(t.info().pending_inputs, None, "{text}");

        // What waits behind it goes once connected again; it does not.
        assert_eq!(t.sessions.input(THREAD, typed("次")).await.queued, Some(true));
        until("the message", 8000, || t.server.called("turn/start").len() == 1).await;
        assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "次");
        assert_eq!(t.server.called(method).len(), 1, "{text}");
    }
}

#[tokio::test]
async fn when_codex_takes_a_command_for_the_shell_or_a_compaction_but_starts_no_turn_the_thread_does_not_stay_busy() {
    let t = Setup::new();
    t.launch().await;
    // Codex answers, then refuses it with an error, and the thread was in a system error already: no turn, and no
    // change of status.
    t.server.handle("thread/read", |_, _| {
        Ok(json!({ "thread": { "id": THREAD, "status": { "type": "systemError" } } }))
    });
    assert!(t.sessions.input(THREAD, typed("/compact")).await.ok);
    assert_eq!(t.info().status, SessionStatus::Busy);
    assert_eq!(t.sessions.input(THREAD, typed("次")).await.queued, Some(true));
    until("the status read again", 5000, || {
        !t.server.called("thread/read").is_empty()
    })
    .await;
    until("the message", 5000, || t.server.called("turn/start").len() == 1).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "次");
}

#[tokio::test]
async fn a_turn_that_starts_after_the_answer_is_not_mistaken_for_one_that_never_came() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("thread/read", |_, _| {
        Ok(json!({ "thread": { "id": THREAD, "status": { "type": "idle" } } }))
    });
    assert!(t.sessions.input(THREAD, typed("!sleep 60")).await.ok);
    t.server.notify(
        "thread/status/changed",
        json!({ "status": { "type": "active", "activeFlags": [] } }),
    );
    t.server.notify(
        "turn/started",
        json!({ "turn": { "id": "shell", "status": "inProgress" } }),
    );
    assert_eq!(t.sessions.input(THREAD, typed("次")).await.queued, Some(true));
    pause(800).await;
    assert!(t.server.called("thread/read").is_empty());
    assert!(t.server.called("turn/start").is_empty());
    assert_eq!(t.info().status, SessionStatus::Busy);
}

#[tokio::test]
async fn interrupting_a_session_busy_with_no_turn_reads_its_status_again() {
    let t = Setup::new();
    t.launch().await;
    // Not read again on its own before the interruption: Codex says it is still at work.
    t.server.handle("thread/read", |_, f| {
        let status = if f.called("turn/interrupt").is_empty() && f.called("thread/read").len() <= 1 {
            "active"
        } else {
            "idle"
        };
        Ok(json!({ "thread": { "id": THREAD, "status": { "type": status, "activeFlags": [] } } }))
    });
    assert!(t.sessions.input(THREAD, typed("!true")).await.ok);
    assert_eq!(t.info().status, SessionStatus::Busy);
    until("read once", 5000, || t.server.called("thread/read").len() == 1).await;
    pause(50).await;
    assert_eq!(t.info().status, SessionStatus::Busy);
    let r = t.sessions.interrupt(THREAD).await;
    assert_eq!(r.error.as_deref(), Some("作業中ではありません。"));
    assert_eq!(t.server.called("thread/read").len(), 2);
    assert_eq!(t.info().status, SessionStatus::Idle);
}

#[tokio::test]
async fn a_message_naming_one_of_codexs_skills_after_a_slash_takes_the_skill_and_the_rest_go_as_typed() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("skills/list", |p, _| {
        assert_eq!(p["cwds"], json!(["/work"]));
        Ok(json!({ "data": [{ "cwd": "/work", "errors": [], "skills": [
            { "name": "review-agent", "description": "Review", "path": "/s/review/SKILL.md", "enabled": true, "scope": "system" },
        ] }] }))
    });
    // Each turn ends before turn/start is answered, so that the next message goes.
    t.server.handle("turn/start", |_, f| {
        let id = format!("turn-{}", f.called("turn/start").len());
        f.notify("turn/completed", json!({ "turn": { "id": id, "status": "completed" } }));
        f.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        Ok(json!({ "turn": { "id": id, "status": "completed" } }))
    });
    t.sessions.input(THREAD, typed("/review-agent 直前の commit")).await;
    assert_eq!(
        t.server.called("turn/start")[0]["input"],
        json!([
            { "type": "text", "text": "/review-agent 直前の commit", "text_elements": [] },
            { "type": "skill", "name": "review-agent", "path": "/s/review/SKILL.md" },
        ])
    );
    for text in ["/plan 明日の作業", "review-agent を使って"] {
        t.sessions.input(THREAD, typed(text)).await;
    }
    until("the messages", 5000, || t.server.called("turn/start").len() == 3).await;
    let sent = t.server.called("turn/start");
    assert_eq!(
        sent[1]["input"],
        json!([{ "type": "text", "text": "/plan 明日の作業", "text_elements": [] }])
    );
    assert_eq!(sent[2]["input"].as_array().unwrap().len(), 1);
    // Asked only for a message that names something after "/".
    assert_eq!(t.server.called("skills/list").len(), 2);
}

#[tokio::test]
async fn the_events_of_a_turn_are_those_the_gasho_server_makes_notifications_from() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("お願いします")).await;
    t.server.notify(
        "turn/started",
        json!({ "turn": { "id": "turn-1", "status": "inProgress" } }),
    );
    until("the start", 5000, || t.named("UserPromptSubmit").len() == 1).await;
    let start = &t.named("UserPromptSubmit")[0];
    assert_eq!(start.summary.as_deref(), Some("お願いします"));
    assert_eq!(start.cwd.as_deref(), Some("/work"));

    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "終わりました" } }),
    );
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    assert_eq!(t.named("Stop")[0].summary.as_deref(), Some("終わりました"));

    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-2", "status": "failed", "error": { "message": "上限です" } } }),
    );
    until("the failure", 5000, || t.named("StopFailure").len() == 1).await;
    assert_eq!(t.named("StopFailure")[0].summary.as_deref(), Some("上限です"));
}

// 4rtofl/Gasho.Daemon#511
#[tokio::test]
async fn a_turn_that_codex_ends_at_a_usage_limit_is_known_from_other_failures_until_the_next_one() {
    let t = Setup::new();
    t.launch().await;
    let ended = async |n: usize, info: Value| {
        let error = json!({ "message": "x", "codexErrorInfo": info });
        t.server.notify(
            "turn/completed",
            json!({ "turn": { "id": format!("turn-{n}"), "status": "failed", "error": error } }),
        );
        until("the failure", 5000, || t.named("StopFailure").len() == n).await;
        t.sessions.stopped_at_limit(THREAD)
    };
    assert!(!ended(1, json!("rateLimitExceeded")).await);
    assert!(ended(2, json!("usageLimitExceeded")).await);
    t.server.notify(
        "turn/started",
        json!({ "turn": { "id": "turn-3", "status": "inProgress" } }),
    );
    until("the next turn", 5000, || !t.sessions.stopped_at_limit(THREAD)).await;
}

#[tokio::test]
async fn an_interrupted_turn_stops_by_its_id_leaves_its_mark_and_is_no_stop() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("x")).await;
    assert!(t.sessions.interrupt(THREAD).await.ok);
    assert_eq!(
        t.server.called("turn/interrupt")[0],
        json!({ "threadId": THREAD, "turnId": "turn-1" })
    );
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "interrupted" } }),
    );
    until("the mark", 5000, || {
        t.appended.lock().unwrap().iter().any(|e| e.interrupted == Some(true))
    })
    .await;
    assert!(t.named("Stop").is_empty());
    let again = t.sessions.interrupt(THREAD).await;
    assert_eq!(
        (again.ok, again.error.as_deref()),
        (false, Some("作業中ではありません。"))
    );
}

/// A command as app-server 0.162.0 sends one the agent runs.
fn exec(id: &str, command: &str, status: &str) -> Value {
    json!({
        "type": "commandExecution", "id": id, "command": format!("/bin/zsh -lc '{command}'"),
        "source": "unifiedExecStartup", "status": status, "aggregatedOutput": null, "exitCode": null,
        "commandActions": [{ "type": "unknown", "command": command }],
    })
}

/// The hooks of the tools told so far: the hook, the tool, the summary.
fn told(t: &Setup) -> Vec<(String, Option<String>, Option<String>)> {
    t.events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.event.contains("ToolUse"))
        .map(|e| (e.event.clone(), e.tool_name.clone(), e.summary.clone()))
        .collect()
}

fn hook(event: &str, tool: &str, summary: &str) -> (String, Option<String>, Option<String>) {
    (event.into(), Some(tool.into()), Some(summary.into()))
}

async fn turn_started(t: &Setup) {
    t.sessions.input(THREAD, said("お願いします")).await;
    t.server.notify(
        "turn/started",
        json!({ "turn": { "id": "turn-1", "status": "inProgress" } }),
    );
    until("the start", 5000, || t.named("UserPromptSubmit").len() == 1).await;
}

#[tokio::test]
async fn the_start_and_end_of_a_tool_are_told_as_claude_codes_hooks_tell_them() {
    let t = Setup::new();
    t.launch().await;
    turn_started(&t).await;
    t.server
        .notify("item/started", json!({ "item": exec("e1", "ls -la", "inProgress") }));
    let mut listed = exec("e1", "ls -la", "completed");
    listed["exitCode"] = json!(0);
    t.server.notify("item/completed", json!({ "item": listed }));
    let patch = json!({
        "type": "fileChange", "id": "p1", "status": "inProgress",
        "changes": [{ "path": "/work/a.txt", "kind": { "type": "update" }, "diff": "" }],
    });
    t.server.notify("item/started", json!({ "item": patch }));
    let mut declined = patch.clone();
    declined["status"] = json!("declined");
    t.server.notify("item/completed", json!({ "item": declined }));
    // A command typed after "!" is the person's: Claude Code runs no hook for its shell mode either.
    let mut typed = exec("e2", "pwd", "completed");
    typed["source"] = json!("userShell");
    t.server.notify("item/started", json!({ "item": typed }));
    t.server.notify("item/completed", json!({ "item": typed }));
    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "済み" } }),
    );
    until("the message", 5000, || t.appended().contains(&"m1".to_string())).await;
    // The agent's command, without the shell Codex wraps it in, is told as it begins (gasho-daemon reads
    // `gasho-daemon session wait` from it); the person's is not.
    assert_eq!(
        *t.commands.lock().unwrap(),
        [(THREAD.to_string(), "ls -la".to_string())]
    );
    assert_eq!(
        told(&t),
        [
            hook("PreToolUse", "Bash", "ls -la"),
            hook("PostToolUse", "Bash", "ls -la"),
            hook("PreToolUse", "apply_patch", "/work/a.txt"),
            hook("PostToolUseFailure", "apply_patch", "/work/a.txt"),
        ]
    );
    let pre = &t.named("PreToolUse")[0];
    assert_eq!(
        (
            pre.session_id.as_str(),
            pre.cwd.as_deref(),
            pre.notification_type.as_deref()
        ),
        (THREAD, Some("/work"), None)
    );
}

// The mock of Codex (mock_agents/codex.rs) leaves the commands of its scenario "background" running when its turn
// ends, as Codex does: they are listed in the background, then each ends (4rtofl/Gasho.Daemon#216).
#[tokio::test]
async fn the_mock_of_codexs_commands_in_the_background_are_listed_until_they_end() {
    use crate::mock_agents::codex::{Server, serve_on, store_of};
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("m.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(serve_on(listener, Server::new(store_of(dir.path()))));
    let sessions = CodexSessions::new(options(&dir.path().join("t.json"), &socket, &Default::default()));
    let thread = sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            None,
        )
        .await
        .unwrap()
        .thread_id;
    assert!(sessions.input(&thread, said("/mock:background")).await.ok);
    let info = || Setup::info_of(&sessions);
    until("both listed", 10_000, || {
        info().background.is_some_and(|b| b.len() == 2)
    })
    .await;
    let listed = info().background.unwrap();
    let shown: Vec<(BackgroundTaskKind, &str)> = listed.iter().map(|t| (t.kind, t.title.as_str())).collect();
    assert_eq!(
        shown,
        [
            (BackgroundTaskKind::Shell, "npm test"),
            (BackgroundTaskKind::Shell, "npm run build")
        ]
    );
    assert_eq!(info().status, SessionStatus::Idle);
    until("one left", 10_000, || info().background.is_some_and(|b| b.len() == 1)).await;
    assert_eq!(info().background.unwrap()[0].title, "npm run build");
    until("none left", 10_000, || info().background.is_none()).await;
}

#[tokio::test]
async fn a_command_still_running_when_its_turn_ends_is_listed_in_the_background_until_it_ends() {
    let t = Setup::new();
    t.launch().await;
    turn_started(&t).await;
    t.server.notify(
        "item/started",
        json!({ "item": exec("e1", "sleep 60 && echo done", "inProgress") }),
    );
    until("its start", 5000, || t.named("PreToolUse").len() == 1).await;
    // While the turn goes on, the agent may be waiting for it.
    assert_eq!(t.info().background, None);
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    until("the Stop", 5000, || t.named("Stop").len() == 1).await;
    let listed = t.info().background.expect("listed");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id.as_str(), listed[0].kind, listed[0].title.as_str()),
        ("e1", BackgroundTaskKind::Shell, "sleep 60 && echo done")
    );
    assert_eq!(listed[0].command.as_deref(), Some("sleep 60 && echo done"));
    assert!(listed[0].started_at.is_some());
    assert_eq!(
        t.sessions.stop_task(THREAD, Some("e1")).await.error.as_deref(),
        Some("Codex のバックグラウンドのシェルは、Gasho からは止められません。")
    );

    let mut ended = exec("e1", "sleep 60 && echo done", "completed");
    ended["exitCode"] = json!(0);
    ended["aggregatedOutput"] = json!("done\n");
    t.server.notify("item/completed", json!({ "item": ended }));
    until("no longer listed", 5000, || t.info().background.is_none()).await;
    assert!(t.appended().contains(&"e1:result".to_string()));
    // Its turn has ended: what it works on is no longer the session's.
    assert!(t.named("PostToolUse").is_empty());
    assert_eq!(
        t.sessions.stop_task(THREAD, Some("e1")).await.error.as_deref(),
        Some("このタスクは、もう終わっています。")
    );
}

#[tokio::test]
async fn a_subagent_is_listed_while_it_works_its_tools_are_the_threads_and_stopping_it_interrupts_its_turn() {
    let t = Setup::new();
    t.launch().await;
    turn_started(&t).await;
    // As app-server 0.162.0 sent them.
    let spawn = json!({
        "type": "collabAgentToolCall", "id": "s1", "tool": "spawnAgent", "status": "inProgress",
        "senderThreadId": THREAD, "receiverThreadIds": [], "prompt": "hello.txt を読んで\n中身を報告して",
        "model": "", "reasoningEffort": "medium", "agentsStates": {},
    });
    t.server.notify("item/started", json!({ "item": spawn }));
    let mut spawned = spawn.clone();
    spawned["status"] = json!("completed");
    spawned["receiverThreadIds"] = json!(["agent-1"]);
    spawned["agentsStates"] = json!({ "agent-1": { "status": "pendingInit", "message": null } });
    t.server.notify("item/completed", json!({ "item": spawned }));
    t.server
        .notify("item/started", json!({ "item": exec("e1", "sleep 60", "inProgress") }));
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    until("the Stop", 5000, || t.named("Stop").len() == 1).await;
    let listed = t.info().background.expect("listed");
    assert_eq!(
        listed
            .iter()
            .map(|x| (x.id.as_str(), x.kind, x.title.as_str()))
            .collect::<Vec<_>>(),
        [
            ("agent-1", BackgroundTaskKind::Agent, "hello.txt を読んで"),
            ("e1", BackgroundTaskKind::Shell, "sleep 60"),
        ]
    );

    // Its own thread: its tools are told as the session's, as Claude Code tells a subagent's; what it says is its own.
    let of_agent = |item: Value| json!({ "threadId": "agent-1", "item": item });
    t.server.notify(
        "turn/started",
        json!({ "threadId": "agent-1", "turn": { "id": "turn-a", "status": "inProgress" } }),
    );
    t.server.notify(
        "item/completed",
        of_agent(json!({ "type": "agentMessage", "id": "said", "text": "読みます" })),
    );
    t.server
        .notify("item/started", of_agent(exec("e9", "cat hello.txt", "inProgress")));
    until("its tool", 5000, || told(&t).len() == 4).await;
    let agent_prompt = "hello.txt を読んで\n中身を報告して";
    assert_eq!(
        told(&t),
        [
            hook("PreToolUse", "Agent", agent_prompt),
            hook("PostToolUse", "Agent", agent_prompt),
            hook("PreToolUse", "Bash", "sleep 60"),
            hook("PreToolUse", "Bash", "cat hello.txt"),
        ]
    );
    assert_eq!(t.named("PreToolUse")[2].session_id, THREAD);
    assert!(!t.appended().contains(&"said".to_string()));

    // The subagent stops; the command is said to be left running.
    let r = t.sessions.stop_task(THREAD, None).await;
    assert_eq!(
        (r.ok, r.warning.as_deref()),
        (
            true,
            Some("Codex のバックグラウンドのシェルは、Gasho からは止められません。")
        )
    );
    assert_eq!(
        t.server.called("turn/interrupt"),
        [json!({ "threadId": "agent-1", "turnId": "turn-a" })]
    );
    t.server.notify(
        "turn/completed",
        json!({ "threadId": "agent-1", "turn": { "id": "turn-a", "status": "interrupted" } }),
    );
    until("no longer listed", 5000, || {
        t.info().background.is_some_and(|b| b.len() == 1)
    })
    .await;
    // Its command ends with its turn, as app-server 0.174.0 told none of its end.
    assert_eq!(told(&t)[4..], [hook("PostToolUseFailure", "Bash", "cat hello.txt")]);
    // Its turn is not the session's.
    assert_eq!(t.named("Stop").len(), 1);
    assert!(t.appended().iter().all(|u| !u.contains("interrupted")));
}

#[tokio::test]
async fn an_approval_shows_until_it_is_answered_and_the_answer_goes_back_to_codex() {
    let t = Setup::new();
    t.launch().await;
    t.server.ask(
        json!(11),
        "item/commandExecution/requestApproval",
        json!({ "command": "rm a", "proposedExecpolicyAmendment": ["rm", "a"] }),
    );
    until("the request", 5000, || {
        t.info().permission_requests.is_some_and(|r| r.len() == 1)
    })
    .await;
    assert_eq!(
        t.info().permission_requests.unwrap()[0].always.as_deref(),
        Some("ずっと・すべての Codex で、「rm a」で始まるコマンド")
    );
    let n = &t.named("Notification")[0];
    assert_eq!(n.notification_type.as_deref(), Some("permission_prompt"));
    assert_eq!(n.tool_name.as_deref(), Some("Bash"));

    assert_eq!(
        t.sessions.answer(THREAD, "codex-11", PermissionDecision::Always, None),
        None
    );
    until("the answer", 5000, || t.server.answers().iter().any(|a| a["id"] == 11)).await;
    let answer = t.server.answers().into_iter().find(|a| a["id"] == 11).unwrap();
    assert_eq!(
        answer["result"],
        json!({ "decision": { "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["rm", "a"] } } })
    );
    assert_eq!(t.info().permission_requests, None);
    assert!(
        t.sessions
            .answer(THREAD, "codex-11", PermissionDecision::Allow, None)
            .is_some()
    );
}

#[tokio::test]
async fn an_approval_answered_elsewhere_goes_away() {
    let t = Setup::new();
    t.launch().await;
    t.server.ask(
        json!(12),
        "item/commandExecution/requestApproval",
        json!({ "command": "ls" }),
    );
    until("the request", 5000, || t.info().permission_requests.is_some()).await;
    t.server.notify("serverRequest/resolved", json!({ "requestId": 12 }));
    until("gone", 5000, || t.info().permission_requests.is_none()).await;
    assert!(!t.server.answers().iter().any(|a| a["id"] == 12));
}

#[tokio::test]
async fn what_gasho_cannot_answer_is_refused_at_once_another_clients_thread_is_left_to_that_client() {
    let t = Setup::new();
    t.launch().await;
    t.server.ask(json!(13), "mcpServer/elicitation/request", json!({}));
    until("the refusal", 5000, || t.server.answers().iter().any(|a| a["id"] == 13)).await;
    let refusal = t.server.answers().into_iter().find(|a| a["id"] == 13).unwrap();
    assert_eq!(refusal["error"]["code"], -32601);

    t.server.ask(
        json!(14),
        "item/commandExecution/requestApproval",
        json!({ "threadId": "someone-elses", "command": "ls" }),
    );
    t.server.notify(
        "thread/status/changed",
        json!({ "threadId": "someone-elses", "status": { "type": "active", "activeFlags": [] } }),
    );
    pause(50).await;
    assert!(!t.server.answers().iter().any(|a| a["id"] == 14));
    assert_eq!(t.info().permission_requests, None);
    assert_eq!(t.info().status, SessionStatus::Idle);
}

#[tokio::test]
async fn the_conversation_is_read_page_by_page_and_what_comes_later_is_added_once() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("thread/turns/list", |p, _| {
        Ok(if p.get("cursor").is_some() {
            json!({ "data": [{ "id": "t2", "status": "interrupted" }], "nextCursor": null })
        } else {
            json!({ "data": [{ "id": "t1", "status": "completed" }], "nextCursor": "next-turns" })
        })
    });
    t.server.handle("thread/items/list", |p, _| {
        Ok(if p.get("cursor").is_some() {
            json!({ "data": [{ "turnId": "t2", "item": { "type": "userMessage", "id": "u2", "content": [{ "type": "text", "text": "b" }] } }], "nextCursor": null })
        } else {
            json!({ "data": [{ "turnId": "t1", "item": { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "a" }] } }], "nextCursor": "next-items" })
        })
    });
    let (entries, start, total, error) = t.sessions.page(THREAD, None, 2).await;
    assert_eq!(error, None);
    assert_eq!(
        entries.iter().map(|e| e.uuid.as_str()).collect::<Vec<_>>(),
        ["u2", "t2:interrupted"]
    );
    assert_eq!((start, total), (1, 3));
    let (before, ..) = t.sessions.page(THREAD, Some(1), 2).await;
    assert_eq!(before.iter().map(|e| e.uuid.as_str()).collect::<Vec<_>>(), ["u1"]);

    let item = json!({ "item": { "type": "agentMessage", "id": "m9", "text": "c" } });
    t.server.notify("item/completed", item.clone());
    t.server.notify("item/completed", item);
    until("the new entry", 5000, || !t.appended().is_empty()).await;
    pause(30).await;
    assert_eq!(t.appended(), ["m9"]);
    assert_eq!(t.sessions.page(THREAD, None, 10).await.2, 4);
}

#[tokio::test]
async fn a_message_the_conversation_has_cut_is_read_again_whole() {
    let t = Setup::new();
    t.launch().await;
    let long = "あ".repeat(50_000);
    let (sent, said) = (long.clone(), format!("{long}終わり"));
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "t1", "status": "completed" }], "nextCursor": null }))
    });
    let answer = said.clone();
    t.server.handle("thread/items/list", move |p, _| {
        Ok(if p.get("cursor").is_some() {
            json!({ "data": [{ "turnId": "t1", "item": { "type": "agentMessage", "id": "m1", "text": answer } }], "nextCursor": null })
        } else {
            json!({ "data": [
                { "turnId": "t1", "item": { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": sent }, { "type": "text", "text": "b" }] } },
                { "turnId": "t1", "item": { "type": "agentMessage", "id": "m0", "text": "短い" } }
            ], "nextCursor": "next-items" })
        })
    });
    let entries = t.sessions.page(THREAD, None, 10).await.0;
    let cut: Vec<String> = entries
        .iter()
        .filter(|e| matches!(&e.blocks[0], gasho_protocol::TranscriptBlock::Text { text, .. } if crate::codex_map::was_cut(text)))
        .map(|e| e.uuid.clone())
        .collect();
    assert_eq!(cut, ["u1", "m1"]);
    let whole = t.sessions.whole_texts(THREAD, &cut).await.unwrap();
    assert_eq!(whole.len(), 2);
    assert_eq!(whole["u1"], format!("{long}\nb"));
    assert_eq!(whole["m1"], said);
}

// 4rtofl/Gasho.Daemon#410: a thread that ran over codex-acp has what was told with a message in it.
#[tokio::test]
async fn a_message_read_again_whole_is_without_the_note_told_with_it() {
    let t = Setup::new();
    t.launch().await;
    let long = "あ".repeat(50_000);
    let sent = format!("{long}終わり\n\n{}", crate::g2::simplify::note());
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "t1", "status": "completed" }], "nextCursor": null }))
    });
    t.server.handle("thread/items/list", move |_, _| {
        Ok(json!({ "data": [
            { "turnId": "t1", "item": { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": sent }] } }
        ], "nextCursor": null }))
    });
    let whole = t.sessions.whole_texts(THREAD, &["u1".to_string()]).await.unwrap();
    assert_eq!(whole["u1"], format!("{long}終わり"));
}

#[tokio::test]
async fn the_turns_of_a_conversation_read_are_known_a_message_after_begins_one_and_a_completed_turn_is_told() {
    let t = Setup::new();
    t.launch().await;
    // Not read yet: no turn is known, and a message coming meanwhile tells none.
    assert_eq!(t.sessions.known_turns(THREAD), None);
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "t1", "status": "completed" }], "nextCursor": null }))
    });
    t.server.handle("thread/items/list", |_, _| {
        Ok(json!({ "data": [
            { "turnId": "t1", "item": { "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "直して" }] } },
            { "turnId": "t1", "item": { "type": "agentMessage", "id": "m1", "text": "直しました。続けて" } }
        ], "nextCursor": null }))
    });
    let turns = t.sessions.turns(THREAD).await.unwrap();
    assert_eq!(
        turns
            .iter()
            .map(|t| (t.index.0, t.uuid.as_str(), t.prompt.as_str(), t.answer.as_deref()))
            .collect::<Vec<_>>(),
        [(0, "u1", "直して", Some("直しました。"))]
    );

    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "userMessage", "id": "u2", "content": [{ "type": "text", "text": "見直して" }] } }),
    );
    until("the turn told", 5000, || !t.turns.lock().unwrap().is_empty()).await;
    let told = t.turns.lock().unwrap().clone();
    assert_eq!(
        told.iter().map(|t| (t.index.0, t.prompt.as_str())).collect::<Vec<_>>(),
        [(2, "見直して")]
    );
    // An agent's message is no turn of its own.
    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m2", "text": "見直しました。" } }),
    );
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "t2", "status": "completed", "items": [] } }),
    );
    until("the end told", 5000, || !t.ended.lock().unwrap().is_empty()).await;
    assert_eq!(*t.ended.lock().unwrap(), ["見直しました。"]);
    assert_eq!(t.turns.lock().unwrap().len(), 1);
    assert_eq!(t.sessions.known_turns(THREAD).map(|t| t.len()), Some(2));
    // An interrupted turn is not titled.
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "t3", "status": "interrupted", "items": [] } }),
    );
    pause(50).await;
    assert_eq!(t.ended.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_inputs_waiting_for_a_thread_are_listed_and_may_be_cancelled_until_they_are_sent() {
    let t = Setup::new();
    t.launch().await;
    let asked = |id: &str, text: &str| CodexInput {
        id: Some(id.into()),
        ..said(text)
    };
    t.sessions.input(THREAD, asked("r1", "1つ目")).await;
    assert_eq!(t.info().status, SessionStatus::Busy);
    t.sessions.input(THREAD, asked("r2", "2つ目")).await;
    t.sessions.input(THREAD, asked("r3", "3つ目")).await;
    let waiting = |t: &Setup| {
        t.sessions
            .waiting(THREAD)
            .into_iter()
            .map(|q| q.id.unwrap_or_default())
            .collect::<Vec<_>>()
    };
    // The one sent is no longer waiting.
    assert_eq!(waiting(&t), ["r2", "r3"]);
    assert!(t.sessions.cancel_input(THREAD, "r2").await);
    assert!(!t.sessions.cancel_input(THREAD, "r1").await);
    assert!(!t.sessions.cancel_input(THREAD, "r9").await);
    assert_eq!(waiting(&t), ["r3"]);
    assert_eq!(t.info().pending_inputs.map(|p| p.0), Some(1));
    // Kept in the file with the id of its request.
    assert_eq!(kept(&t)[0]["inputs"][0]["id"], json!("r3"));

    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the third input", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "3つ目");
    until("none waiting", 5000, || waiting(&t).is_empty()).await;
    assert!(!t.sessions.cancel_input(THREAD, "r3").await);
}

#[tokio::test]
async fn a_thread_with_no_message_yet_has_an_empty_conversation() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("thread/turns/list", |_, _| {
        Err(
            "thread thread-1 is not materialized yet; thread/turns/list is unavailable before first user message"
                .into(),
        )
    });
    assert_eq!(t.sessions.page(THREAD, None, 80).await, (Vec::new(), 0, 0, None));
    assert!(t.server.called("thread/items/list").is_empty());
}

#[tokio::test]
async fn after_the_connection_ends_it_connects_again_the_thread_is_loaded_waiting_inputs_go_and_an_approval_is_not_told_twice()
 {
    let t = Setup::new();
    t.launch().await;
    t.server.ask(
        json!(15),
        "item/commandExecution/requestApproval",
        json!({ "command": "ls" }),
    );
    until("the request", 5000, || t.info().permission_requests.is_some()).await;

    t.server.drop_clients();
    until("the end of the connection", 5000, || {
        t.info().status == SessionStatus::Unknown
    })
    .await;
    assert_eq!(t.info().permission_requests, None);
    assert_eq!(
        t.sessions.input(THREAD, said("待っている発言")).await.queued,
        Some(true)
    );

    until("the thread loaded again", 8000, || {
        t.server.called("thread/resume").len() == 1
    })
    .await;
    assert_eq!(
        t.server.called("thread/resume")[0],
        json!({ "threadId": THREAD, "excludeTurns": true })
    );
    until("the input sent", 5000, || t.server.called("turn/start").len() == 1).await;

    until("connected", 5000, || t.server.clients() == 1).await;
    t.server.ask(
        json!(15),
        "item/commandExecution/requestApproval",
        json!({ "command": "ls" }),
    );
    until("the request again", 5000, || t.info().permission_requests.is_some()).await;
    assert_eq!(t.named("Notification").len(), 1);
}

#[tokio::test]
async fn a_turn_that_ended_while_the_connection_was_gone_is_told_and_its_messages_reach_the_browsers() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.page(THREAD, None, 80).await;
    t.sessions.input(THREAD, said("長い作業")).await;
    assert_eq!(t.info().status, SessionStatus::Busy);

    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "turn-1", "status": "completed" }], "nextCursor": null }))
    });
    t.server.handle("thread/items/list", |_, _| {
        Ok(json!({ "data": [{ "turnId": "turn-1", "item": { "type": "agentMessage", "id": "m1", "text": "終わりました" } }], "nextCursor": null }))
    });
    t.server.drop_clients();
    until("the Stop", 8000, || t.named("Stop").len() == 1).await;
    assert_eq!(t.named("Stop")[0].summary.as_deref(), Some("終わりました"));
    assert_eq!(t.appended(), ["m1"]);
}

/// Makes the next reconnection stop while it reads the folder, and ends that connection there; returns what lets it
/// go on.
async fn drop_while_reading_the_folder(t: &Setup) -> Arc<Notify> {
    let hold = Arc::new(Notify::new());
    *t.folder.hold.lock().unwrap() = Some(hold.clone());
    t.server.drop_clients();
    until("reading the folder", 8000, || t.folder.reading.load(Ordering::SeqCst)).await;
    *t.folder.hold.lock().unwrap() = None;
    t.server.drop_clients();
    until("the connection ended", 5000, || t.server.clients() == 0).await;
    hold
}

#[tokio::test]
async fn when_the_connection_ends_during_a_reconnection_a_session_with_its_conversation_open_connects_again() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.page(THREAD, None, 80).await;

    let release = drop_while_reading_the_folder(&t).await;
    release.notify_one();
    until("the thread loaded again", 8000, || {
        t.server.called("thread/resume").len() == 2
    })
    .await;
    until("usable", 5000, || t.info().status == SessionStatus::Idle).await;
    assert_eq!(t.sessions.page(THREAD, None, 80).await, (Vec::new(), 0, 0, None));
}

#[tokio::test]
async fn when_the_retry_comes_during_a_reconnection_that_then_fails_another_retry_follows() {
    let t = Setup::new();
    t.launch().await;

    let release = drop_while_reading_the_folder(&t).await;
    // The retry after the connection ended finds the reconnection still going on.
    pause(1300).await;
    release.notify_one();
    until("the thread loaded again", 8000, || {
        t.server.called("thread/resume").len() == 2
    })
    .await;
    until("usable", 5000, || t.info().status == SessionStatus::Idle).await;
}

// codex-sessions.test.ts:429
#[tokio::test]
async fn after_a_restart_of_gasho_daemon_the_sessions_are_loaded_again_from_the_file() {
    let t = Setup::new();
    assert!(
        t.sessions
            .launch(
                "/work",
                Some("続きの作業"),
                None,
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .is_ok()
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&t.file).unwrap().permissions().mode() & 0o777, 0o600);
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap();
    let at = kept[0]["launchedAt"].as_i64().unwrap();
    // As the TypeScript version writes it: two spaces, and a line's end at the end. The account is this version's.
    assert_eq!(
        std::fs::read_to_string(&t.file).unwrap(),
        format!(
            "[\n  {{\n    \"threadId\": \"{THREAD}\",\n    \"cwd\": \"/work\",\n    \"name\": \"続きの作業\",\n    \"launchedAt\": {at},\n    \"account\": \"home\",\n{}  }}\n]\n",
            NO_USAGE_YET
        )
    );
    t.server.drop_clients();

    t.server.set_status(json!({ "type": "active", "activeFlags": [] }));
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "turn-7", "status": "inProgress" }], "nextCursor": null }))
    });
    let again = t.make();
    again.load().await;
    until("loaded", 5000, || {
        again
            .sessions()
            .first()
            .is_some_and(|s| s.status == SessionStatus::Busy)
    })
    .await;
    assert_eq!(Setup::info_of(&again).name.as_deref(), Some("続きの作業"));
    assert!(again.interrupt(THREAD).await.ok);
    assert_eq!(t.server.called("turn/interrupt").last().unwrap()["turnId"], "turn-7");
}

// 4rtofl/Gasho.Daemon#528: an update of gasho-daemon stopped the app-server it had started, and the turns in it.
#[tokio::test]
async fn a_turn_goes_on_in_the_app_server_while_gasho_daemon_starts_again_and_the_next_one_tells_its_end() {
    let mut t = Setup::new();
    let (first, _, stopped) = sessions_starting(&t, Ok(true));
    t.sessions = first.clone();
    t.launch().await;
    first.input(THREAD, said("長い作業")).await;
    assert_eq!(Setup::info_of(&first).status, SessionStatus::Busy);

    first.detach_all().await;
    until("left", 5000, || t.server.clients() == 0).await;
    assert_eq!(stopped.load(Ordering::SeqCst), 0);

    t.server.set_status(json!({ "type": "active", "activeFlags": [] }));
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "turn-1", "status": "inProgress" }], "nextCursor": null }))
    });
    let again = t.make();
    again.load().await;
    until("the turn goes on", 5000, || {
        Setup::info_of(&again).status == SessionStatus::Busy
    })
    .await;
    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "終わりました" } }),
    );
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    assert_eq!(t.named("Stop")[0].summary.as_deref(), Some("終わりました"));
    assert_eq!(t.appended(), ["m1"]);
    until("idle", 5000, || Setup::info_of(&again).status == SessionStatus::Idle).await;
    assert!(t.named("StopFailure").is_empty());
}

/// The thread's only turn, as the app-server tells it once it is loaded again.
fn the_turn_is(t: &Setup, status: &'static str) {
    t.server.handle("thread/turns/list", move |_, _| {
        Ok(json!({ "data": [{ "id": "turn-1", "status": status }], "nextCursor": null }))
    });
}

/// gasho-daemon ends, and the next one loads what it kept: it has no session until the file is read.
async fn started_again(t: &Setup, before: &Arc<CodexSessions>) -> Arc<CodexSessions> {
    before.detach_all().await;
    until("left", 5000, || t.server.clients() == 0).await;
    let again = t.make();
    let loading = again.clone();
    tokio::spawn(async move { loading.load().await });
    until("loaded", 5000, || Setup::status_of(&again) == Some(SessionStatus::Idle)).await;
    again
}

// 4rtofl/Gasho.Daemon#670: what the one before still had to save came between what the next one wrote, which then had a
// file it could not read, or the turn that it had told the end of.
#[tokio::test]
async fn once_gasho_daemon_has_left_its_sessions_their_file_is_the_next_ones() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("長い作業")).await;
    the_turn_is(&t, "interrupted");
    let again = started_again(&t, &t.sessions).await;
    until("the failure", 5000, || !t.named("StopFailure").is_empty()).await;
    until("kept as over", 5000, || {
        std::fs::read_to_string(&t.file).is_ok_and(|kept| !kept.contains("\"turn\""))
    })
    .await;
    let parent = |id: &str| gasho_protocol::SessionParent {
        session_id: id.into(),
        cwd: "/repo".into(),
    };
    again.set_parent(&[THREAD.to_string()], &parent("of-the-next")).await;
    let of_the_next = std::fs::read_to_string(&t.file).unwrap();
    assert!(of_the_next.contains("of-the-next"));

    t.sessions
        .set_parent(&[THREAD.to_string()], &parent("of-the-one-before"))
        .await;
    assert_eq!(std::fs::read_to_string(&t.file).unwrap(), of_the_next);

    started_again(&t, &again).await;
    pause(30).await;
    assert_eq!(t.named("StopFailure").len(), 1);
}

// 4rtofl/Gasho.Daemon#530: a turn that stopped with gasho-daemon and the app-server left no word to the person. Codex
// marks it as interrupted in the conversation by itself.
#[tokio::test]
async fn a_turn_cut_with_gasho_daemon_and_the_app_server_is_told_once_however_often_gasho_daemon_starts_again() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("長い作業")).await;
    the_turn_is(&t, "interrupted");
    let mut sessions = t.sessions.clone();
    for _ in 0..3 {
        sessions = started_again(&t, &sessions).await;
        until("the failure", 5000, || !t.named("StopFailure").is_empty()).await;
        let (entries, ..) = sessions.page(THREAD, None, 80).await;
        assert_eq!(entries.iter().filter(|e| e.interrupted == Some(true)).count(), 1);
    }
    pause(30).await;
    // A conversation open in a browser is told of Codex's mark too: it does not read the conversation again.
    assert_eq!(t.appended(), ["turn-1:interrupted"]);
    assert_eq!(t.named("StopFailure").len(), 1);
    assert_eq!(t.named("StopFailure")[0].summary.as_deref(), Some(TURN_CUT));
    assert!(t.named("Stop").is_empty());
    assert_eq!(t.server.called("turn/start").len(), 1);
}

#[tokio::test]
async fn a_turn_that_completed_while_gasho_daemon_was_away_is_told_as_ended_and_not_as_cut() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("長い作業")).await;
    the_turn_is(&t, "completed");
    let again = started_again(&t, &t.sessions).await;
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    started_again(&t, &again).await;
    pause(30).await;
    assert_eq!(t.named("Stop").len(), 1);
    assert!(t.named("StopFailure").is_empty());
}

#[tokio::test]
async fn a_turn_that_ended_before_gasho_daemon_did_is_not_told_again() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("長い作業")).await;
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    // Written as the turn ends, not as gasho-daemon does: it may be killed.
    until("kept as over", 5000, || {
        std::fs::read_to_string(&t.file).is_ok_and(|kept| !kept.contains("\"turn\""))
    })
    .await;
    the_turn_is(&t, "completed");
    started_again(&t, &t.sessions).await;
    pause(30).await;
    assert_eq!(t.named("Stop").len(), 1);
    assert!(t.named("StopFailure").is_empty());
}

#[tokio::test]
async fn a_turn_cut_with_the_app_server_while_gasho_daemon_goes_on_is_told_as_cut_and_not_as_ended() {
    let t = Setup::new();
    t.launch().await;
    // Read before: what it lacks of the conversation is told as the thread is loaded again.
    t.sessions.page(THREAD, None, 80).await;
    t.sessions.input(THREAD, said("長い作業")).await;
    the_turn_is(&t, "interrupted");
    t.server.drop_clients();
    until("the failure", 8000, || t.named("StopFailure").len() == 1).await;
    assert_eq!(t.appended(), ["turn-1:interrupted"]);
    assert_eq!(t.named("StopFailure")[0].summary.as_deref(), Some(TURN_CUT));
    assert!(t.named("Stop").is_empty());
}

/// The items of the turn "turn-1", as thread/items/list gives them: what the person said (u1), and the agent's messages.
fn its_items_are(t: &Setup, messages: &'static [&'static str]) {
    t.server.handle("thread/items/list", move |_, _| {
        let said = json!({ "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "長い作業" }] });
        let items = messages
            .iter()
            .map(|id| json!({ "type": "agentMessage", "id": id, "text": format!("{id} の文") }));
        let data: Vec<Value> = std::iter::once(said)
            .chain(items)
            .map(|item| json!({ "turnId": "turn-1", "item": item }))
            .collect();
        Ok(json!({ "data": data, "nextCursor": null }))
    });
}

/// A turn under way whose instruction (u1) and first message (m1) the browsers have.
async fn working(t: &Setup) {
    t.launch().await;
    t.sessions.input(THREAD, said("長い作業")).await;
    let user = json!({ "type": "userMessage", "id": "u1", "content": [{ "type": "text", "text": "長い作業" }] });
    t.server.notify("item/completed", json!({ "item": user }));
    t.server.notify(
        "item/completed",
        json!({ "item": { "type": "agentMessage", "id": "m1", "text": "m1 の文" } }),
    );
    until("the first message", 5000, || t.appended() == ["u1", "m1"]).await;
}

// 4rtofl/Gasho.Daemon#536: a browser reads a conversation once, as it opens it: what Codex said while gasho-daemon was
// away did not reach one that stayed open. No page is read here, as none is by such a browser.
#[tokio::test]
async fn what_codex_said_while_gasho_daemon_was_away_reaches_the_browsers_once_the_turn_has_ended() {
    let t = Setup::new();
    working(&t).await;
    the_turn_is(&t, "completed");
    its_items_are(&t, &["m1", "m2", "m3"]);
    let again = started_again(&t, &t.sessions).await;
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    // Those told before gasho-daemon ended are not told again.
    assert_eq!(t.appended(), ["u1", "m1", "m2", "m3"]);
    assert_eq!(t.named("Stop")[0].summary.as_deref(), Some("m3 の文"));
    started_again(&t, &again).await;
    pause(30).await;
    assert_eq!(t.appended(), ["u1", "m1", "m2", "m3"]);
}

#[tokio::test]
async fn what_codex_said_while_gasho_daemon_was_away_reaches_the_browsers_while_the_turn_goes_on() {
    let t = Setup::new();
    working(&t).await;
    the_turn_is(&t, "inProgress");
    its_items_are(&t, &["m1", "m2"]);
    t.server.set_status(json!({ "type": "active", "activeFlags": [] }));
    t.sessions.detach_all().await;
    until("left", 5000, || t.server.clients() == 0).await;
    let again = t.make();
    again.load().await;
    until("what it said", 5000, || t.appended() == ["u1", "m1", "m2"]).await;
    // Told by the app-server too, as it was read.
    for id in ["m2", "m3"] {
        t.server.notify(
            "item/completed",
            json!({ "item": { "type": "agentMessage", "id": id, "text": "続き" } }),
        );
    }
    until("the next message", 5000, || t.appended().contains(&"m3".to_string())).await;
    assert_eq!(t.appended(), ["u1", "m1", "m2", "m3"]);
}

#[tokio::test]
async fn a_conversation_that_gained_nothing_while_gasho_daemon_was_away_is_told_nothing() {
    let t = Setup::new();
    working(&t).await;
    the_turn_is(&t, "completed");
    its_items_are(&t, &["m1"]);
    let again = started_again(&t, &t.sessions).await;
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    assert_eq!(t.appended(), ["u1", "m1"]);
    // Nor is one that was idle as gasho-daemon ended read at all.
    let read = t.server.called("thread/items/list").len();
    started_again(&t, &again).await;
    pause(30).await;
    assert_eq!(t.appended(), ["u1", "m1"]);
    assert_eq!(t.server.called("thread/items/list").len(), read);
}

#[tokio::test]
async fn a_thread_with_no_message_yet_whose_command_ended_while_gasho_daemon_was_away_is_loaded_again() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, typed("!sleep 1")).await;
    assert_eq!(t.info().status, SessionStatus::Busy);
    t.server.handle("thread/turns/list", |_, _| {
        Err("thread thread-1 is not materialized yet".into())
    });
    started_again(&t, &t.sessions).await;
    until("the end", 5000, || t.named("Stop").len() == 1).await;
    assert!(t.named("StopFailure").is_empty());
}

// The session that launched a thread is kept with it, and read again after a restart of gasho-daemon.
#[tokio::test]
async fn the_parent_of_a_session_is_kept_in_the_file_and_loaded_again() {
    let t = Setup::new();
    let parent = gasho_protocol::SessionParent {
        session_id: "parent-1".into(),
        cwd: "/repo".into(),
    };
    assert!(
        t.sessions
            .launch(
                "/work",
                None,
                None,
                None,
                None,
                Some(parent.clone()),
                false,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    assert_eq!(t.info().launched_by.as_ref(), Some(&parent));
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap();
    assert_eq!(
        kept[0]["launchedBy"],
        json!({ "sessionId": "parent-1", "cwd": "/repo" })
    );
    t.server.drop_clients();

    let again = t.make();
    again.load().await;
    assert_eq!(Setup::info_of(&again).launched_by, Some(parent));
}

#[tokio::test]
async fn the_file_of_the_typescript_version_is_read() {
    let t = Setup::new();
    std::fs::write(
        &t.file,
        "[\n  {\n    \"threadId\": \"thread-1\",\n    \"cwd\": \"/work\",\n    \"launchedAt\": 1764547200000.4\n  },\n  { \"threadId\": 7, \"cwd\": \"/x\" }\n]\n",
    )
    .unwrap();
    let again = t.make();
    again.load().await;
    let s = again.sessions();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].started_at.map(|a| a.0), Some(1_764_547_200_000));
    assert_eq!(s[0].name, None);
    until("loaded", 5000, || Setup::info_of(&again).status == SessionStatus::Idle).await;
}

#[tokio::test]
async fn a_thread_that_could_not_be_loaded_is_loaded_again_and_the_input_waiting_for_it_goes() {
    let t = Setup::new();
    t.launch().await;
    let failures = AtomicI32::new(1);
    t.server.handle("thread/resume", move |p, _| {
        if failures.fetch_sub(1, Ordering::SeqCst) > 0 {
            return Err("the thread is busy loading".into());
        }
        Ok(json!({
            "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null, "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    t.server.drop_clients();
    until("the failed load", 8000, || t.server.called("thread/resume").len() == 1).await;
    until("not usable yet", 5000, || t.info().status == SessionStatus::Unknown).await;
    assert_eq!(
        t.sessions.input(THREAD, said("待っている発言")).await.queued,
        Some(true)
    );
    until("loaded again", 8000, || t.server.called("thread/resume").len() == 2).await;
    until("usable", 5000, || t.server.called("turn/start").len() == 1).await;
    until("nothing waits", 5000, || t.info().pending_inputs.is_none()).await;
}

#[tokio::test]
async fn a_session_removed_while_its_thread_waits_to_be_loaded_again_is_not_loaded() {
    let t = Setup::new();
    t.launch().await;
    t.server
        .handle("thread/resume", |_, _| Err("the thread is busy loading".into()));
    t.server.drop_clients();
    until("the failed load", 8000, || t.server.called("thread/resume").len() == 1).await;
    assert!(t.sessions.remove(THREAD).await.ok);
    pause(1300).await;
    assert_eq!(t.server.called("thread/resume").len(), 1);
}

#[tokio::test]
async fn a_thread_codex_no_longer_has_is_taken_off_the_list() {
    let t = Setup::new();
    t.launch().await;
    t.server.drop_clients();
    t.server.handle("thread/resume", |_, _| {
        Err(format!("no rollout found for thread id {THREAD}"))
    });
    let again = t.make();
    again.load().await;
    until("gone", 5000, || again.sessions().is_empty()).await;
    // Told once the file is saved without it.
    until("its end", 5000, || !t.named("SessionEnd").is_empty()).await;
}

#[tokio::test]
async fn removing_a_session_stops_its_turn_and_leaves_the_thread_the_conversation_stays_with_codex() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("x")).await;
    assert!(t.sessions.remove(THREAD).await.ok);
    assert_eq!(
        t.server.called("turn/interrupt")[0],
        json!({ "threadId": THREAD, "turnId": "turn-1" })
    );
    assert_eq!(t.server.called("thread/unsubscribe")[0], json!({ "threadId": THREAD }));
    assert!(!t.sessions.has(THREAD));
    assert_eq!(t.named("SessionEnd").len(), 1);
    assert_eq!(t.named("SessionEnd")[0].summary.as_deref(), Some("removed"));
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap();
    assert_eq!(kept, json!([]));
    let again = t.make();
    again.load().await;
    assert!(again.sessions().is_empty());
}

#[tokio::test]
async fn a_fork_is_a_new_session_named_here_and_in_codex_and_the_session_forked_goes_on() {
    let t = Setup::new();
    t.launch().await;
    assert_eq!(
        t.sessions.fork(THREAD, "調査 のフォーク", None).await.as_deref(),
        Ok("fork-1")
    );
    assert_eq!(
        t.server.called("thread/fork")[0],
        json!({ "threadId": THREAD, "excludeTurns": true })
    );
    assert_eq!(
        t.server.called("thread/name/set").last(),
        Some(&json!({ "threadId": "fork-1", "name": "調査 のフォーク" }))
    );
    let listed: Vec<(String, Option<String>)> = t
        .sessions
        .sessions()
        .into_iter()
        .map(|s| (s.session_id, s.name))
        .collect();
    assert_eq!(
        listed,
        [
            (THREAD.to_string(), None),
            ("fork-1".to_string(), Some("調査 のフォーク".to_string()))
        ]
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap();
    assert_eq!(
        (&kept[1]["threadId"], &kept[1]["name"]),
        (&json!("fork-1"), &json!("調査 のフォーク"))
    );

    // A thread with no message yet has nothing to copy.
    t.server.handle("thread/fork", |p, _| {
        Err(format!(
            "no rollout found for thread id {}",
            p["threadId"].as_str().unwrap()
        ))
    });
    assert_eq!(t.sessions.fork(THREAD, "x", None).await, Err(NOTHING_SAID.into()));
    assert!(t.sessions.fork("another", "x", None).await.is_err());
    assert_eq!(t.server.called("thread/fork").len(), 2);
}

#[tokio::test]
async fn a_thread_gasho_does_not_have_open_is_opened_again_in_its_folder_named_after_its_first_message_in_gasho_alone()
{
    let t = Setup::new();
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().to_string_lossy().into_owned();
    let answer = {
        let cwd = cwd.clone();
        move |p: &Value, _: &crate::codex_rpc::tests::Fake| {
            let id = p["threadId"].as_str().unwrap();
            match id {
                "gone" => Err(format!("no rollout found for thread id {id}")),
                "moved" => {
                    Ok(json!({ "thread": { "id": id, "cwd": "/no/such/folder", "status": { "type": "idle" } } }))
                }
                _ => Ok(json!({
                    "thread": {
                        "id": id, "cwd": cwd, "status": { "type": "idle" }, "name": null, "preview": " 前の\n作業 ",
                        "createdAt": 100, "updatedAt": 200,
                    },
                    "model": "gpt-test",
                })),
            }
        }
    };
    t.server.handle("thread/resume", answer);
    assert_eq!(
        t.sessions.reopen("old", &|_: &str| false, None).await.as_deref(),
        Ok("old")
    );
    assert_eq!(
        t.server.called("thread/resume")[0],
        json!({ "threadId": "old", "excludeTurns": true })
    );
    let s = t.info();
    assert_eq!((s.cwd.as_str(), s.name.as_deref()), (cwd.as_str(), Some("前の 作業")));
    assert_eq!(s.status, SessionStatus::Idle);
    assert!(t.server.called("thread/name/set").is_empty());
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap();
    assert_eq!(kept[0]["threadId"], "old");

    // Open already: nothing is asked of Codex.
    assert_eq!(
        t.sessions.reopen("old", &|_: &str| false, None).await.as_deref(),
        Ok("old")
    );
    assert_eq!(t.server.called("thread/resume").len(), 1);

    assert_eq!(
        t.sessions.reopen("gone", &|_: &str| false, None).await,
        Err(crate::history::NO_RECORD.into())
    );
    // Its folder is gone: the thread is left again, and is no session.
    assert_eq!(
        t.sessions.reopen("moved", &|_: &str| false, None).await,
        Err("会話のフォルダーがありません：/no/such/folder".into())
    );
    assert_eq!(t.server.called("thread/unsubscribe"), [json!({ "threadId": "moved" })]);
    assert_eq!(t.sessions.sessions().len(), 1);
}

fn ids_of(threads: &[Value]) -> Vec<&str> {
    threads.iter().map(|t| t["id"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn a_folders_past_threads_are_asked_for_by_it_page_by_page_the_last_used_first_without_those_open() {
    let t = Setup::new();
    t.launch().await;
    let thread = |id: &str, at: i64| json!({ "id": id, "cwd": "/work", "updatedAt": at, "preview": id });
    t.server.handle("thread/list", move |p, _| {
        Ok(match p.get("cursor") {
            None => json!({ "data": [thread(THREAD, 300), thread("a", 200)], "nextCursor": "next" }),
            Some(_) => json!({ "data": [thread("b", 100)], "nextCursor": null }),
        })
    });
    let past = t.sessions.past_threads("/work", false, 30).await.unwrap();
    assert_eq!(ids_of(&past), ["a", "b"]);
    let asked = t.server.called("thread/list");
    assert_eq!(
        asked[0],
        json!({ "sortKey": "updated_at", "limit": 50, "cwd": "/work" })
    );
    assert_eq!(asked[1]["cursor"], "next");
    // Once there are enough, the next page is not asked for.
    let past = t.sessions.past_threads("/work", false, 1).await.unwrap();
    assert_eq!(ids_of(&past), ["a"]);
    assert_eq!(t.server.called("thread/list").len(), 3);

    t.server
        .handle("thread/list", |_, _| Err("Method not found: thread/list".into()));
    assert!(t.sessions.past_threads("/work", false, 30).await.is_err());
}

#[tokio::test]
async fn with_the_folders_inside_it_all_threads_are_read_and_those_of_the_folder_and_inside_it_kept() {
    let t = Setup::new();
    t.server.handle("thread/list", |_, _| {
        Ok(json!({
            "data": [
                { "id": "inside", "cwd": "/w/app/web", "updatedAt": 4 },
                { "id": "beside", "cwd": "/w/app-x", "updatedAt": 3 },
                { "id": "top", "cwd": "/w/app", "updatedAt": 2 },
                { "id": "elsewhere", "cwd": "/v", "updatedAt": 1 },
            ],
            "nextCursor": null,
        }))
    });
    let past = t.sessions.past_threads("/w/app", true, 30).await.unwrap();
    assert_eq!(ids_of(&past), ["inside", "top"]);
    assert_eq!(
        t.server.called("thread/list")[0],
        json!({ "sortKey": "updated_at", "limit": 50 })
    );
}

fn kept(t: &Setup) -> Value {
    serde_json::from_str(&std::fs::read_to_string(&t.file).unwrap()).unwrap()
}

/// A turn of the thread ended, and it is idle: it has a conversation that Codex keeps.
async fn finish_turn(t: &Setup, turn: &str) {
    t.server.notify(
        "turn/completed",
        json!({ "turn": { "id": turn, "status": "completed", "items": [] } }),
    );
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("idle", 5000, || t.info().status == SessionStatus::Idle).await;
}

#[tokio::test]
async fn a_session_started_without_a_name_is_named_after_its_first_message_in_gasho_and_in_codex() {
    let t = Setup::new();
    t.launch().await;
    assert_eq!(kept(&t)[0]["autoName"], true);
    let first = format!("{}\n2 行目", "あ".repeat(70));
    t.sessions.input(THREAD, said(&first)).await;
    let name = "あ".repeat(60);
    until("named", 5000, || t.info().name.as_deref() == Some(name.as_str())).await;
    until("told to Codex", 5000, || !t.server.called("thread/name/set").is_empty()).await;
    assert_eq!(
        t.server.called("thread/name/set"),
        vec![json!({ "threadId": THREAD, "name": name })]
    );
    until("saved", 5000, || kept(&t)[0]["name"] == json!(name)).await;
    assert_eq!(kept(&t)[0].get("autoName"), None);

    // Only after the first message.
    finish_turn(&t, "turn-1").await;
    t.sessions.input(THREAD, said("2つ目")).await;
    until("the second turn", 5000, || t.server.called("turn/start").len() == 2).await;
    pause(100).await;
    assert_eq!(t.server.called("thread/name/set").len(), 1);
}

#[tokio::test]
async fn a_session_named_before_its_first_message_keeps_that_name() {
    let t = Setup::new();
    t.launch().await;
    t.server
        .notify("thread/name/updated", json!({ "threadName": "Codex で付けた名前" }));
    until("named", 5000, || t.info().name.as_deref() == Some("Codex で付けた名前")).await;
    t.sessions.input(THREAD, said("最初の発言")).await;
    pause(100).await;
    assert!(t.server.called("thread/name/set").is_empty());
    assert_eq!(t.info().name.as_deref(), Some("Codex で付けた名前"));
}

#[tokio::test]
async fn a_first_message_sent_while_gasho_daemon_was_away_names_the_session_once_it_is_loaded_again() {
    let t = Setup::new();
    t.launch().await;
    t.server.drop_clients();
    t.server.handle("thread/resume", |p, _| {
        Ok(json!({
            "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null,
                        "preview": "ターミナルから送った発言", "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    let again = t.make();
    again.load().await;
    until("named", 5000, || {
        again.sessions().first().and_then(|s| s.name.clone()).as_deref() == Some("ターミナルから送った発言")
    })
    .await;
    until("told to Codex", 5000, || !t.server.called("thread/name/set").is_empty()).await;
}

#[tokio::test]
async fn an_idle_session_left_alone_is_hibernated_and_an_input_loads_it_again_and_goes() {
    let t = Setup::new();
    t.launch().await;
    // A thread with no message yet would be gone once unloaded.
    t.sessions.hibernate_idle(0).await;
    assert!(t.server.called("thread/unsubscribe").is_empty());
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    // Used just now.
    t.sessions.hibernate_idle(60_000).await;
    assert!(t.server.called("thread/unsubscribe").is_empty());

    t.sessions.hibernate_idle(0).await;
    assert_eq!(
        t.server.called("thread/unsubscribe"),
        vec![json!({ "threadId": THREAD })]
    );
    let s = t.info();
    assert_eq!(s.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(s.status, SessionStatus::Idle);
    assert!(kept(&t)[0]["hibernated"]["at"].is_i64());
    // The app-server unloads it: it stays so.
    t.server.notify("thread/closed", json!({}));
    pause(200).await;
    assert!(t.server.called("thread/resume").is_empty());
    // Its conversation is read without loading it.
    assert_eq!(t.sessions.page(THREAD, None, 80).await.3, None);
    assert!(t.server.called("thread/resume").is_empty());

    assert_eq!(t.sessions.input(THREAD, said("続き")).await.queued, Some(true));
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "続き");
    assert_eq!(t.info().hibernation, None);
    until("saved awake", 5000, || kept(&t)[0].get("hibernated").is_none()).await;
}

#[tokio::test]
async fn a_hibernated_session_stays_unloaded_after_a_restart_until_it_is_woken_and_says_why_it_could_not_come_back() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();

    let again = t.make();
    again.load().await;
    pause(300).await;
    assert_eq!(t.server.clients(), 0);
    assert!(t.server.called("thread/resume").is_empty());
    assert_eq!(
        Setup::info_of(&again).hibernation,
        Some(SessionInfoHibernation::Hibernated)
    );
    assert_eq!(again.waiting_inputs(), 0);

    t.server
        .handle("thread/resume", |_, _| Err("the thread is busy loading".into()));
    assert_eq!(again.input(THREAD, said("戻ってから送る")).await.queued, Some(true));
    until("the failed load", 5000, || {
        Setup::info_of(&again).resume_error.is_some()
    })
    .await;
    let s = Setup::info_of(&again);
    assert_eq!(
        s.resume_error.as_deref(),
        Some("Codex のスレッドを読み込み直せませんでした：the thread is busy loading")
    );
    assert_eq!(s.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(s.pending_inputs.map(|p| p.0), Some(1));
    assert_eq!(again.waiting_inputs(), 0);
    assert_eq!(kept(&t)[0]["inputs"], json!([{ "text": "戻ってから送る" }]));

    t.server.handle("thread/resume", |p, _| {
        Ok(json!({
            "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null,
                        "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    again.wake(THREAD);
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "戻ってから送る");
    let s = Setup::info_of(&again);
    assert_eq!((s.hibernation, s.resume_error), (None, None));
}

#[tokio::test]
async fn inputs_waiting_when_gasho_daemon_stops_are_kept_and_sent_after_a_restart_once_the_thread_is_idle() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("1つ目")).await;
    assert_eq!(t.sessions.input(THREAD, said("2つ目")).await.queued, Some(true));
    assert_eq!(kept(&t)[0]["inputs"], json!([{ "text": "2つ目" }]));
    t.server.drop_clients();

    t.server.set_status(json!({ "type": "active", "activeFlags": [] }));
    let again = t.make();
    again.load().await;
    until("loaded", 5000, || Setup::info_of(&again).status == SessionStatus::Busy).await;
    assert_eq!(Setup::info_of(&again).pending_inputs.map(|p| p.0), Some(1));
    assert_eq!(t.server.called("turn/start").len(), 1);
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "2つ目");
    until("nothing kept", 5000, || kept(&t)[0].get("inputs").is_none()).await;
}

#[tokio::test]
async fn an_input_codex_took_before_gasho_daemon_stopped_is_not_sent_again_one_it_did_not_take_is() {
    let t = Setup::new();
    let at = 1_796_000_000_000_i64;
    std::fs::write(
        &t.file,
        json!([{ "threadId": THREAD, "cwd": "/work", "launchedAt": 1,
                 "inputs": [{ "text": "送った", "typingAt": at }, { "text": "まだ" }] }])
        .to_string(),
    )
    .unwrap();
    t.server.handle("thread/turns/list", move |_, _| {
        Ok(json!({ "data": [
            { "id": "turn-9", "status": "completed", "startedAt": at / 1000, "items": [
                { "type": "userMessage", "id": "u9", "startedAtMs": at + 20,
                  "content": [{ "type": "text", "text": "送った", "text_elements": [] }] },
            ] },
            { "id": "turn-8", "status": "completed", "items": [
                { "type": "userMessage", "id": "u8", "startedAtMs": at - 60_000,
                  "content": [{ "type": "text", "text": "まだ", "text_elements": [] }] },
            ] },
        ], "nextCursor": null }))
    });
    let again = t.make();
    again.load().await;
    until("the input sent", 5000, || t.server.called("turn/start").len() == 1).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "まだ");
    pause(100).await;
    assert_eq!(t.server.called("turn/start").len(), 1);
}

#[tokio::test]
async fn a_command_for_the_shell_that_may_have_run_before_gasho_daemon_stopped_is_not_sent_again() {
    let t = Setup::new();
    let at = 1_796_000_000_000_i64;
    // Saved with the mark of Gasho's screen; a "!" from the control socket is saved without it, and goes as a message.
    std::fs::write(
        &t.file,
        json!([{ "threadId": THREAD, "cwd": "/work", "launchedAt": 1,
                 "inputs": [{ "text": "!git push", "typingAt": at, "shell": true },
                            { "text": "!echo 発言として", "shell": false }] }])
        .to_string(),
    )
    .unwrap();
    let again = t.make();
    again.load().await;
    until("the message sent", 5000, || t.server.called("turn/start").len() == 1).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "!echo 発言として");
    assert!(t.server.called("thread/shellCommand").is_empty());
    until("the failure", 5000, || !t.named("StopFailure").is_empty()).await;
    assert!(
        t.named("StopFailure")[0]
            .summary
            .as_deref()
            .unwrap()
            .contains("実行されたかどうか分かりません")
    );
}

#[tokio::test]
async fn an_input_with_images_waiting_when_gasho_daemon_stops_is_sent_with_its_images_after_a_restart() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("1つ目")).await;
    let with_images = CodexInput {
        text: "見て\n\n@/a/1-x.png\n@/a/2-notes.txt".into(),
        images: vec!["/a/1-x.png".into()],
        ..CodexInput::default()
    };
    assert_eq!(t.sessions.input(THREAD, with_images).await.queued, Some(true));
    assert_eq!(
        kept(&t)[0]["inputs"],
        json!([{ "text": "見て\n\n@/a/1-x.png\n@/a/2-notes.txt", "images": ["/a/1-x.png"] }])
    );
    t.server.drop_clients();

    t.server.set_status(json!({ "type": "active", "activeFlags": [] }));
    let again = t.make();
    again.load().await;
    until("loaded", 5000, || Setup::info_of(&again).status == SessionStatus::Busy).await;
    t.server
        .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(
        t.server.called("turn/start")[1]["input"],
        json!([
            { "type": "text", "text": "見て\n\n@/a/1-x.png\n@/a/2-notes.txt", "text_elements": [] },
            { "type": "localImage", "path": "/a/1-x.png" },
        ])
    );
}

#[tokio::test]
async fn an_input_of_an_image_alone_is_rechecked_by_its_images() {
    let at = 1_796_000_000_000_i64;
    // An image alone (no text) was being sent when gasho-daemon stopped. Codex's last message since is also an image
    // alone: the input is not sent again only if it is the same image.
    for (seen, sent_again) in [("/a/1-x.png", false), ("/a/2-y.png", true)] {
        let t = Setup::new();
        std::fs::write(
            &t.file,
            json!([{ "threadId": THREAD, "cwd": "/work", "launchedAt": 1,
                     "inputs": [{ "text": "", "images": ["/a/1-x.png"], "typingAt": at }, { "text": "次" }] }])
            .to_string(),
        )
        .unwrap();
        t.server.handle("thread/turns/list", move |_, _| {
            Ok(json!({ "data": [
                { "id": "turn-9", "status": "completed", "startedAt": at / 1000, "items": [
                    { "type": "userMessage", "id": "u9", "startedAtMs": at + 20,
                      "content": [{ "type": "localImage", "path": seen }] },
                ] },
            ], "nextCursor": null }))
        });
        let again = t.make();
        again.load().await;
        until("an input sent", 5000, || !t.server.called("turn/start").is_empty()).await;
        let first = &t.server.called("turn/start")[0];
        if sent_again {
            assert_eq!(first["input"], json!([{ "type": "localImage", "path": "/a/1-x.png" }]));
        } else {
            assert_eq!(text_of_input(first), "次");
        }
        pause(100).await;
        assert_eq!(t.server.called("turn/start").len(), 1);
    }
}

#[tokio::test]
async fn session_wake_and_an_input_while_the_thread_is_being_left_load_it_once_it_has_been_left() {
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    let sessions = t.sessions.clone();
    t.server.handle("thread/unsubscribe", move |_, _| {
        // Comes in before Codex has answered.
        sessions.wake(THREAD);
        Ok(json!({ "status": "unsubscribed" }))
    });
    t.sessions.hibernate_idle(0).await;
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    until("awake", 5000, || t.info().hibernation.is_none()).await;
}

#[test]
fn a_session_is_named_after_the_first_line_of_its_message_that_says_something() {
    assert_eq!(name_line("最初の行\n2 行め"), Some("最初の行"));
    assert_eq!(
        name_line("\n  @/a/attachments/1-x.png @/a/2-y.png\n画像を見て"),
        Some("画像を見て")
    );
    assert_eq!(name_line("/review\n!ls\n本文"), Some("本文"));
    assert_eq!(name_line("@/a/attachments/1-x.png"), None);
    assert_eq!(name_line("/compact"), None);
}

#[test]
fn a_saved_input_is_read_without_the_fields_an_older_version_did_not_save_and_keeps_them_when_it_has_them() {
    let old: CodexInput = serde_json::from_value(json!({ "text": "古い形", "typingAt": 5 })).unwrap();
    assert_eq!(
        old,
        CodexInput {
            text: "古い形".into(),
            typing_at: Some(Int(5)),
            ..CodexInput::default()
        }
    );
    assert_eq!(json!(old), json!({ "text": "古い形", "typingAt": 5 }));
    let full = json!({ "text": "添付つき", "images": ["/a/1-x.png"], "model": "gpt-test", "effort": "high",
                       "typingAt": 5, "recheck": true });
    let read: CodexInput = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(read.images, vec!["/a/1-x.png".to_string()]);
    assert_eq!(
        (read.model.as_deref(), read.effort.as_deref()),
        (Some("gpt-test"), Some("high"))
    );
    assert_eq!(json!(read), full);
}

#[tokio::test]
async fn a_session_woken_without_an_input_is_not_hibernated_again_at_the_next_check() {
    let t = Setup::new();
    std::fs::write(
        &t.file,
        json!([{ "threadId": THREAD, "cwd": "/work", "launchedAt": 1, "hibernated": { "at": 2 } }]).to_string(),
    )
    .unwrap();
    // Its last activity is long past.
    t.server.handle("thread/resume", |p, _| {
        Ok(json!({
            "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null,
                        "preview": "最初の発言", "createdAt": 1, "updatedAt": 1 },
            "model": "gpt-test",
        }))
    });
    let again = t.make();
    again.load().await;
    again.wake(THREAD);
    until("awake", 5000, || Setup::info_of(&again).hibernation.is_none()).await;
    again.hibernate_idle(60_000).await;
    assert!(t.server.called("thread/unsubscribe").is_empty());
    assert_eq!(Setup::info_of(&again).hibernation, None);
    until("saved awake", 5000, || kept(&t)[0].get("hibernated").is_none()).await;
    assert!(kept(&t)[0]["launchedAt"].as_i64().unwrap() > 1);
}

#[tokio::test]
async fn a_session_loaded_again_before_its_first_message_is_still_named_after_it() {
    let t = Setup::new();
    t.launch().await;
    t.server.drop_clients();
    t.server.handle("thread/resume", |p, _| {
        Ok(json!({
            "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null,
                        "preview": "", "createdAt": 100, "updatedAt": 200 },
            "model": "gpt-test",
        }))
    });
    let again = t.make();
    again.load().await;
    until("loaded", 5000, || Setup::info_of(&again).status == SessionStatus::Idle).await;
    again.input(THREAD, said("最初の発言")).await;
    until("named", 5000, || {
        Setup::info_of(&again).name.as_deref() == Some("最初の発言")
    })
    .await;
}

#[tokio::test]
async fn an_input_whose_turn_start_the_connection_ended_before_answering_is_not_sent_again_if_codex_took_it() {
    let t = Setup::new();
    t.launch().await;
    t.server.handle("turn/start", |p, f| {
        let text = p["input"][0]["text"].clone();
        f.handle("thread/turns/list", move |_, _| {
            Ok(json!({ "data": [{ "id": "turn-1", "status": "completed", "items": [
                { "type": "userMessage", "id": "u1", "startedAtMs": now_ms(), "content": [{ "type": "text", "text": text }] },
            ] }], "nextCursor": null }))
        });
        // Said idle before thread/resume is answered: nothing is sent before what Codex took is known.
        f.handle("thread/resume", |p, f| {
            f.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
            Ok(json!({
                "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" }, "name": null,
                            "createdAt": 100, "updatedAt": 200 },
                "model": "gpt-test",
            }))
        });
        f.drop_clients();
        Ok(json!({ "turn": { "id": "turn-1", "status": "inProgress" } }))
    });
    t.sessions.input(THREAD, said("一度だけ")).await;
    until("loaded again", 8000, || t.server.called("thread/resume").len() == 1).await;
    until("nothing waits", 5000, || t.info().pending_inputs.is_none()).await;
    pause(200).await;
    assert_eq!(t.server.called("turn/start").len(), 1);
}

/// What codex-threads.json keeps of a thread started before Codex reported its tokens.
const NO_USAGE_YET: &str = r#"    "usage": {
      "seen": {
        "input": 0,
        "output": 0,
        "cacheWrite": 0,
        "cacheRead": 0
      },
      "total": {
        "input": 0,
        "output": 0,
        "cacheWrite": 0,
        "cacheRead": 0
      },
      "hours": [],
      "days": []
    }
"#;

/// thread/tokenUsage/updated as the app-server sends it: `inputTokens` holds the cached ones.
fn token_usage(input: i64, cached: i64, output: i64, context: i64, window: Value) -> Value {
    json!({
        "turnId": "turn-1",
        "tokenUsage": {
            "total": {
                "totalTokens": input + output, "inputTokens": input, "cachedInputTokens": cached,
                "outputTokens": output, "reasoningOutputTokens": 0,
            },
            "last": {
                "totalTokens": context, "inputTokens": context, "cachedInputTokens": 0, "outputTokens": 0,
                "reasoningOutputTokens": 0,
            },
            "modelContextWindow": window,
        },
    })
}

fn sum(s: &SessionInfo) -> i64 {
    s.tokens
        .as_ref()
        .map_or(0, |t| t.input.0 + t.output.0 + t.cache_write.0 + t.cache_read.0)
}

#[tokio::test]
async fn codexs_token_usage_gives_the_context_window_and_the_tokens_which_a_restart_does_not_count_twice() {
    let t = Setup::new();
    t.launch().await;
    // Nothing until Codex reports it.
    let wire = serde_json::to_value(t.info()).unwrap();
    assert_eq!(
        (&wire["context"], &wire["tokens"], &wire["tokenHours"]),
        (&Value::Null, &Value::Null, &Value::Null)
    );

    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(1000, 600, 50, 1050, json!(200_000)),
    );
    until("the first report", 5000, || t.info().tokens.is_some()).await;
    let s = t.info();
    let tokens = s.tokens.as_ref().unwrap();
    assert_eq!(
        (
            tokens.input.0,
            tokens.output.0,
            tokens.cache_write.0,
            tokens.cache_read.0
        ),
        (400, 50, 0, 600)
    );
    let c = s.context.unwrap();
    assert_eq!((c.used.0, c.size.0, c.percent), (1050, 200_000, 1.0));
    assert_eq!(s.token_hours.map(|h| h.len()), Some(1));
    until("its days", 5000, || t.counted() == Some(1050)).await;

    // A report without the model's window leaves the context window as it was.
    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(3000, 2000, 150, 2100, Value::Null),
    );
    until("the second reply", 5000, || t.counted() == Some(3150)).await;
    assert_eq!(t.info().context.map(|c| c.used.0), Some(1050));

    // After a restart the kept total is the base: the days are told again, and only what is new is added.
    until("kept", 5000, || {
        std::fs::read_to_string(&t.file).is_ok_and(|f| f.contains("3150"))
    })
    .await;
    t.days.lock().unwrap().clear();
    t.server.drop_clients();
    let again = t.make();
    again.load().await;
    assert_eq!(t.counted(), Some(3150));
    assert_eq!(sum(&Setup::info_of(&again)), 3150);
    until("loaded again", 5000, || {
        Setup::info_of(&again).status == SessionStatus::Idle
    })
    .await;
    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(4000, 2500, 200, 3000, json!(200_000)),
    );
    until("the reply after the restart", 5000, || t.counted() == Some(4200)).await;
    assert_eq!(sum(&Setup::info_of(&again)), 4200);
}

fn info_of_id(s: &CodexSessions, id: &str) -> SessionInfo {
    s.sessions()
        .into_iter()
        .find(|s| s.session_id == id)
        .expect("the session")
}

#[tokio::test]
async fn a_fork_counts_only_what_it_adds_to_the_tokens_it_carries_over_from_the_session_forked() {
    let t = Setup::new();
    t.launch().await;
    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(9000, 0, 100, 9100, json!(200_000)),
    );
    until("the source's report", 5000, || t.counted() == Some(9100)).await;
    assert_eq!(t.sessions.fork(THREAD, "フォーク", None).await.as_deref(), Ok("fork-1"));
    let counted = |id: &str| t.days.lock().unwrap().get(id).map(|d| d.values().sum::<i64>());
    // The fork's first report holds the conversation copied from the source: only the reply after it is the fork's.
    let mut report = token_usage(9200, 0, 130, 9330, json!(200_000));
    report["threadId"] = json!("fork-1");
    t.server.notify("thread/tokenUsage/updated", report);
    until("the fork's report", 5000, || counted("fork-1") == Some(230)).await;
    assert_eq!(sum(&info_of_id(&t.sessions, "fork-1")), 230);
    // The source counts as it did.
    assert_eq!(counted(THREAD), Some(9100));
    assert_eq!(sum(&info_of_id(&t.sessions, THREAD)), 9100);
}

#[tokio::test]
async fn a_thread_opened_again_adds_to_the_days_counted_for_it_before_without_counting_them_again() {
    let t = Setup::new();
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().to_string_lossy().into_owned();
    t.server.handle("thread/resume", move |p, _| {
        Ok(json!({ "thread": { "id": p["threadId"], "cwd": cwd, "status": { "type": "idle" } } }))
    });
    let today = crate::token_days::token_day_of(crate::util::now_ms());
    // What TokenDays counted for it while Gasho had it open before.
    t.days.lock().unwrap().insert(
        "old".into(),
        [("2026-01-01".to_string(), 500), (today.clone(), 300)].into(),
    );
    assert_eq!(
        t.sessions.reopen("old", &|_: &str| false, None).await.as_deref(),
        Ok("old")
    );
    let report = |input: i64, output: i64| -> Value {
        let mut p = token_usage(input, 0, output, input + output, json!(200_000));
        p["threadId"] = json!("old");
        p
    };
    let today_of = |t: &Setup| t.days.lock().unwrap()["old"].get(&today).copied();
    // Its first report is what the whole conversation has used: today's tokens stay as they were.
    t.server.notify("thread/tokenUsage/updated", report(9000, 100));
    until("the first report", 5000, || {
        info_of_id(&t.sessions, "old").tokens.is_some()
    })
    .await;
    assert_eq!(today_of(&t), Some(300));
    assert_eq!(t.days.lock().unwrap()["old"]["2026-01-01"], 500);
    // What it uses from then on adds to them.
    t.server.notify("thread/tokenUsage/updated", report(9200, 130));
    until("the next reply", 5000, || today_of(&t) == Some(530)).await;
    assert_eq!(sum(&info_of_id(&t.sessions, "old")), 9330);
}

#[tokio::test]
async fn a_thread_kept_without_its_tokens_counts_only_what_it_uses_from_then_on() {
    let t = Setup::new();
    std::fs::write(
        &t.file,
        format!("[{{ \"threadId\": \"{THREAD}\", \"cwd\": \"/work\", \"launchedAt\": 1 }}]"),
    )
    .unwrap();
    let sessions = t.make();
    sessions.load().await;
    until("loaded", 5000, || {
        Setup::info_of(&sessions).status == SessionStatus::Idle
    })
    .await;

    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(9000, 0, 100, 9100, json!(400_000)),
    );
    until("the first report", 5000, || Setup::info_of(&sessions).tokens.is_some()).await;
    assert_eq!(t.counted(), Some(0));
    t.server.notify(
        "thread/tokenUsage/updated",
        token_usage(9200, 0, 130, 9330, json!(400_000)),
    );
    until("the next reply", 5000, || t.counted() == Some(230)).await;
    // What it had used before is in the session's total, though not in any day.
    assert_eq!(sum(&Setup::info_of(&sessions)), 9330);
}

/// Sessions whose app-server `starts` (as `codex app-server daemon start` answers: it was started then, or it ran
/// already; or an error), counting how often it is started and stopped.
fn sessions_starting(t: &Setup, starts: Result<bool, String>) -> (Arc<CodexSessions>, Arc<AtomicI32>, Arc<AtomicI32>) {
    let (started, stopped) = (Arc::new(AtomicI32::new(0)), Arc::new(AtomicI32::new(0)));
    let mut o = options(&t.file, &t.server.socket, &t.folder);
    let socket = t.server.socket.to_string_lossy().into_owned();
    let counted = started.clone();
    o.start_server = Arc::new(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        let r = starts.clone().map(|started| crate::codex::CodexServer {
            socket: socket.clone(),
            started,
        });
        Box::pin(async move { r })
    });
    let counted = stopped.clone();
    o.stop_server = Arc::new(move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    });
    (CodexSessions::new(o), started, stopped)
}

fn list_threads(t: &Setup, ids: &'static [&'static str]) {
    t.server.handle("thread/list", move |_, _| {
        let data: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "id": id, "cwd": "/w/app", "updatedAt": 1, "preview": id }))
            .collect();
        Ok(json!({ "data": data, "nextCursor": null }))
    });
}

const WAIT: Duration = Duration::from_secs(2);

#[tokio::test]
async fn without_a_connection_the_history_does_not_wait_for_codex_lists_its_threads_for_the_next_time_and_stops_the_app_server_started_for_it()
 {
    let t = Setup::new();
    list_threads(&t, &["a", "b"]);
    let (sessions, started, stopped) = sessions_starting(&t, Ok(true));
    // Nothing listed yet: none of Codex's, at once.
    assert!(sessions.history("/w/app", false, 30, WAIT).await.is_empty());
    until("listed and stopped", 5000, || stopped.load(Ordering::SeqCst) == 1).await;
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(t.server.called("thread/list").len(), 1);
    until("left", 5000, || t.server.clients() == 0).await;
    // The next time, those listed then, while they are listed again.
    let past = sessions.history("/w/app", false, 30, WAIT).await;
    assert_eq!(ids_of(&past), ["a", "b"]);
    until("listed again", 5000, || stopped.load(Ordering::SeqCst) == 2).await;
    assert_eq!(started.load(Ordering::SeqCst), 2);
    // Another folder's are not those.
    assert!(sessions.history("/w/other", false, 30, WAIT).await.is_empty());
}

#[tokio::test]
async fn an_app_server_that_ran_already_is_left_but_not_stopped_after_the_history() {
    let t = Setup::new();
    list_threads(&t, &["a"]);
    let (sessions, _, stopped) = sessions_starting(&t, Ok(false));
    sessions.history("/w/app", false, 30, WAIT).await;
    until("listed", 5000, || t.server.called("thread/list").len() == 1).await;
    until("left", 5000, || t.server.clients() == 0).await;
    pause(100).await;
    assert_eq!(stopped.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn when_the_app_server_cannot_be_started_for_the_history_it_is_not_tried_again_for_a_while() {
    let t = Setup::new();
    let (sessions, started, _) = sessions_starting(&t, Err("no codex".into()));
    assert!(sessions.history("/w/app", false, 30, WAIT).await.is_empty());
    until("tried", 5000, || started.load(Ordering::SeqCst) == 1).await;
    pause(100).await;
    assert!(sessions.history("/w/app", true, 30, WAIT).await.is_empty());
    pause(200).await;
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn with_a_session_of_codex_connected_the_history_waits_a_little_for_its_threads_and_keeps_the_connection() {
    let t = Setup::new();
    list_threads(&t, &["a", THREAD]);
    let (sessions, _, stopped) = sessions_starting(&t, Ok(true));
    assert_eq!(
        sessions
            .launch(
                "/work",
                None,
                None,
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    // The session open is not among them.
    let past = sessions.history("/w/app", false, 30, WAIT).await;
    assert_eq!(ids_of(&past), ["a"]);
    // Not listed in time: those of the last time.
    assert_eq!(
        ids_of(&sessions.history("/w/app", false, 30, Duration::ZERO).await),
        ["a"]
    );
    until("listed again", 5000, || t.server.called("thread/list").len() == 2).await;
    pause(100).await;
    assert_eq!(stopped.load(Ordering::SeqCst), 0);
    assert_eq!(t.server.clients(), 1);
}

/// The share of each window of the plan's limits a session shows, and its plan.
type Seen = Option<(Option<f64>, Option<f64>, Option<String>)>;

fn limits_seen(s: &SessionInfo) -> Seen {
    s.codex_limits.as_ref().map(|l| {
        (
            l.primary.as_ref().map(|w| w.percent),
            l.secondary.as_ref().map(|w| w.percent),
            l.plan.clone(),
        )
    })
}

#[tokio::test]
async fn the_limits_of_the_plan_codex_tells_are_in_every_session_and_follow_its_updates() {
    let t = Setup::new();
    t.server.handle("account/rateLimits/read", |_, _| {
        let window = |percent, mins, at| json!({ "usedPercent": percent, "windowDurationMins": mins, "resetsAt": at });
        Ok(json!({
            "rateLimits": {
                "limitId": "codex",
                "primary": window(12, 300, 1_800_000_000),
                "secondary": window(40, 10080, 1_800_400_000),
                "planType": "plus",
            },
        }))
    });
    std::fs::write(
        &t.file,
        format!(
            "[{{ \"threadId\": \"{THREAD}\", \"cwd\": \"/work\" }}, {{ \"threadId\": \"thread-2\", \"cwd\": \"/x\" }}]"
        ),
    )
    .unwrap();
    let sessions = t.make();
    sessions.load().await;
    let seen = || sessions.sessions().iter().map(limits_seen).collect::<Vec<_>>();
    let told = Some((Some(12.0), Some(40.0), Some("plus".to_string())));
    until("read", 5000, || seen() == [told.clone(), told.clone()]).await;
    let first = sessions.sessions()[0].codex_limits.clone().unwrap();
    let primary = first.primary.unwrap();
    assert_eq!(primary.minutes.map(|m| m.0), Some(300));
    assert_eq!(primary.resets_at.map(|r| r.0), Some(1_800_000_000_000));

    t.server.notify_account(
        "account/rateLimits/updated",
        json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 15 }, "secondary": { "usedPercent": 41 } } }),
    );
    let updated = Some((Some(15.0), Some(41.0), Some("plus".to_string())));
    until("updated", 5000, || seen() == [updated.clone(), updated.clone()]).await;
}

#[tokio::test]
async fn when_codex_tells_no_limits_a_session_goes_on_without_them() {
    for answer in [Ok(json!({})), Err("chatgpt authentication required".to_string())] {
        let t = Setup::new();
        t.server.handle("account/rateLimits/read", move |_, _| answer.clone());
        t.launch().await;
        until("asked", 5000, || t.server.called("account/rateLimits/read").len() == 1).await;
        let r = t.sessions.input(THREAD, said("続けて")).await;
        assert_eq!((r.ok, r.queued), (true, Some(false)));
        assert_eq!(t.server.called("turn/start").len(), 1);
        pause(50).await;
        assert_eq!(t.info().codex_limits, None);
    }
}

/// What account/rateLimits/read answers with the plan's limits: `percent` used of the five hours, on the plan `plan`.
fn read_answer(percent: i64, plan: &str) -> Value {
    json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": percent }, "planType": plan } })
}

#[tokio::test]
async fn a_new_connection_reads_the_limits_again_and_shows_none_when_it_tells_none() {
    let t = Setup::new();
    t.server
        .handle("account/rateLimits/read", |_, _| Ok(read_answer(12, "plus")));
    t.launch().await;
    let plus = Some((Some(12.0), None, Some("plus".to_string())));
    until("read", 5000, || limits_seen(&t.info()) == plus).await;

    // The app-server started again with another login: the limits are read again, and what the first told goes.
    let next: [(Result<Value, String>, Seen); 3] = [
        (
            Ok(read_answer(30, "pro")),
            Some((Some(30.0), None, Some("pro".to_string()))),
        ),
        (
            Ok(json!({ "rateLimits": { "primary": null, "secondary": null } })),
            None,
        ),
        (Err("chatgpt authentication required".to_string()), None),
    ];
    for (round, (answer, seen)) in next.into_iter().enumerate() {
        t.server.handle("account/rateLimits/read", move |_, _| answer.clone());
        t.server.drop_clients();
        until("read again", 8000, || {
            t.server.called("account/rateLimits/read").len() == round + 2
        })
        .await;
        until("loaded again", 5000, || t.info().status == SessionStatus::Idle).await;
        pause(50).await;
        assert_eq!(limits_seen(&t.info()), seen, "round {round}");
    }
}

#[tokio::test]
async fn an_update_told_before_the_answer_to_the_read_stays_and_the_read_gives_its_plan() {
    let t = Setup::new();
    t.server.handle("account/rateLimits/read", |_, fake| {
        fake.notify_account(
            "account/rateLimits/updated",
            json!({ "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 15 } } }),
        );
        Ok(read_answer(12, "plus"))
    });
    t.launch().await;
    let updated = Some((Some(15.0), None, Some("plus".to_string())));
    until("read", 5000, || limits_seen(&t.info()) == updated).await;
    pause(50).await;
    assert_eq!(limits_seen(&t.info()), updated);
}

#[tokio::test]
async fn the_limits_are_read_now_on_the_running_app_server_and_not_without_one() {
    let t = Setup::new();
    assert!(t.sessions.read_limits_now(HOME).await.is_none());
    assert!(t.server.called("account/rateLimits/read").is_empty());
    t.server
        .handle("account/rateLimits/read", |_, _| Ok(read_answer(12, "plus")));
    t.launch().await;
    until("read", 5000, || t.server.called("account/rateLimits/read").len() == 1).await;

    t.server
        .handle("account/rateLimits/read", |_, _| Ok(read_answer(30, "plus")));
    assert_eq!(
        t.sessions.read_limits_now(HOME).await,
        Some(Ok(read_answer(30, "plus")))
    );
    assert_eq!(t.server.called("account/rateLimits/read").len(), 2);
    // Not on another account's.
    assert!(t.sessions.read_limits_now("other").await.is_none());
}

#[tokio::test]
async fn what_an_older_connection_tells_of_the_limits_is_left_out() {
    let t = Setup::new();
    t.server
        .handle("account/rateLimits/read", |_, _| Ok(read_answer(12, "plus")));
    t.launch().await;
    let plus = Some((Some(12.0), None, Some("plus".to_string())));
    until("read", 5000, || limits_seen(&t.info()) == plus).await;

    let older = t.sessions.lock().connection - 1;
    t.sessions.take_read_limits(older, Some(read_answer(90, "pro")));
    t.sessions.take_read_limits(older, None);
    t.sessions
        .take_updated_limits(older, Some(&read_answer(90, "pro")["rateLimits"]));
    assert_eq!(limits_seen(&t.info()), plus);
}

// ---- an app-server for each account (4rtofl/Gasho.Epic#499) ----

/// The account besides "home" whose sessions run in an app-server of their own.
const WORK: &str = "acc-work";

/// Sessions whose threads run in `home`'s app-server or in `work`'s by their account, counting the starts and stops of
/// each (as gasho-daemon started them).
fn sessions_of_two(t: &Setup, work: &FakeAppServer) -> (Arc<CodexSessions>, Arc<Mutex<Vec<String>>>) {
    let stopped: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut o = options(&t.file, &t.server.socket, &t.folder);
    let sockets = [
        (HOME.to_string(), t.server.socket.clone()),
        (WORK.to_string(), work.socket.clone()),
    ];
    o.start_server = Arc::new(move |account| {
        let socket = sockets
            .iter()
            .find(|(a, _)| a == account)
            .map(|(_, s)| s.to_string_lossy().into_owned());
        Box::pin(async move {
            Ok(crate::codex::CodexServer {
                socket: socket.ok_or("no such account")?,
                started: true,
            })
        })
    });
    let s = stopped.clone();
    o.stop_server = Arc::new(move |account| {
        s.lock().unwrap().push(account.to_string());
        Box::pin(async {})
    });
    let events = t.events.clone();
    o.event = Arc::new(move |e| events.lock().unwrap().push(e));
    (CodexSessions::new(o), stopped)
}

/// An app-server of `work`'s whose threads have their own ids, and whose plan's limits are `percent` used.
fn work_server(t: &Setup, percent: i64) -> FakeAppServer {
    let work = FakeAppServer::start(t._dir.path().join("work.sock"));
    work.handle("thread/start", |p, _| {
        Ok(json!({ "thread": { "id": "thread-w", "cwd": p["cwd"], "status": { "type": "idle" } }, "model": "gpt-test" }))
    });
    work.handle("account/rateLimits/read", move |_, _| Ok(read_answer(percent, "pro")));
    work
}

fn info_by(s: &CodexSessions, id: &str) -> SessionInfo {
    s.sessions()
        .into_iter()
        .find(|i| i.session_id == id)
        .expect("a session")
}

#[tokio::test]
async fn each_account_has_an_app_server_of_its_own_whose_limits_its_sessions_show_and_they_keep_it() {
    let t = Setup::new();
    t.server
        .handle("account/rateLimits/read", |_, _| Ok(read_answer(12, "plus")));
    let work = work_server(&t, 70);
    let (sessions, _) = sessions_of_two(&t, &work);

    let home = sessions
        .launch(
            "/work",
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
    assert_eq!(home.map(|l| l.thread_id).as_deref(), Ok(THREAD));
    let other = sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            Some(WORK.into()),
        )
        .await;
    assert_eq!(other.map(|l| l.thread_id).as_deref(), Ok("thread-w"));
    assert_eq!(
        (t.server.called("thread/start").len(), work.called("thread/start").len()),
        (1, 1)
    );
    assert_eq!(info_by(&sessions, THREAD).account.as_deref(), Some(HOME));
    assert_eq!(info_by(&sessions, "thread-w").account.as_deref(), Some(WORK));
    let plus = Some((Some(12.0), None, Some("plus".to_string())));
    let pro = Some((Some(70.0), None, Some("pro".to_string())));
    until("read", 5000, || {
        limits_seen(&info_by(&sessions, THREAD)) == plus && limits_seen(&info_by(&sessions, "thread-w")) == pro
    })
    .await;

    // Its inputs go to its account's app-server, and so does a copy of it.
    sessions.input("thread-w", said("続けて")).await;
    assert_eq!(
        (t.server.called("turn/start").len(), work.called("turn/start").len()),
        (0, 1)
    );
    let fork = sessions.fork("thread-w", "写し", None).await.unwrap();
    assert_eq!(
        (t.server.called("thread/fork").len(), work.called("thread/fork").len()),
        (0, 1)
    );
    assert_eq!(info_by(&sessions, &fork).account.as_deref(), Some(WORK));

    // Once gasho-daemon starts again, each is loaded again into its account's.
    t.server.drop_clients();
    work.drop_clients();
    let (again, _) = sessions_of_two(&t, &work);
    again.load().await;
    until("loaded again", 8000, || {
        t.server.called("thread/resume").len() == 1 && work.called("thread/resume").len() == 2
    })
    .await;
    assert_eq!(t.server.called("thread/resume")[0]["threadId"], THREAD);
    assert_eq!(info_by(&again, "thread-w").account.as_deref(), Some(WORK));
}

#[tokio::test]
async fn an_account_s_app_server_stops_once_no_session_runs_with_it_and_none_stops_with_gasho_daemon() {
    let t = Setup::new();
    let work = work_server(&t, 70);
    let (sessions, stopped) = sessions_of_two(&t, &work);
    sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            None,
        )
        .await
        .unwrap();
    sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            Some(WORK.into()),
        )
        .await
        .unwrap();

    // Used still: nothing stops.
    sessions.stop_idle().await;
    assert!(stopped.lock().unwrap().is_empty());
    sessions.remove("thread-w").await;
    sessions.stop_idle().await;
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
    until("left", 5000, || work.clients() == 0).await;
    // The default's stays for the next session.
    sessions.remove(THREAD).await;
    sessions.stop_idle().await;
    assert_eq!(*stopped.lock().unwrap(), [WORK]);

    // Started again by its next session; gasho-daemon leaves both as it ends.
    sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            Some(WORK.into()),
        )
        .await
        .unwrap();
    sessions.detach_all().await;
    until("left", 5000, || (t.server.clients(), work.clients()) == (0, 0)).await;
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
}

/// The options of a gasho-daemon that starts after one that started the app-servers of `accounts`, which run still; and
/// the accounts whose app-server it stops.
fn started_before(t: &Setup, accounts: &[&str]) -> (CodexOptions, Arc<Mutex<Vec<String>>>) {
    let stopped: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut o = options(&t.file, &t.server.socket, &t.folder);
    o.started_before = accounts.iter().map(|a| a.to_string()).collect();
    let s = stopped.clone();
    o.stop_server = Arc::new(move |account| {
        s.lock().unwrap().push(account.to_string());
        Box::pin(async {})
    });
    (o, stopped)
}

#[tokio::test]
async fn the_app_server_an_earlier_gasho_daemon_started_for_an_account_stops_once_no_session_runs_with_it() {
    let t = Setup::new();
    std::fs::write(
        &t.file,
        json!([{ "threadId": THREAD, "cwd": "/work", "account": WORK, "hibernated": { "at": 1 } }]).to_string(),
    )
    .unwrap();
    let (o, stopped) = started_before(&t, &[HOME, WORK]);
    let sessions = CodexSessions::new(o);
    sessions.load().await;
    // A hibernated session runs with it, without a connection.
    sessions.stop_idle().await;
    assert!(stopped.lock().unwrap().is_empty());
    sessions.remove(THREAD).await;
    sessions.stop_idle().await;
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
    // Once, and not the default's.
    sessions.stop_idle().await;
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
}

#[tokio::test]
async fn the_app_server_an_earlier_gasho_daemon_started_for_an_account_stops_as_it_is_logged_out() {
    let t = Setup::new();
    let (o, stopped) = started_before(&t, &[WORK]);
    let sessions = CodexSessions::new(o);
    assert_eq!(sessions.stop_account(WORK).await, 0);
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
    // One that no gasho-daemon started is left.
    assert_eq!(sessions.stop_account(HOME).await, 0);
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
}

#[tokio::test]
async fn the_sessions_of_an_account_logged_out_go_on_in_the_default_s_app_server() {
    let t = Setup::new();
    let work = work_server(&t, 70);
    let (sessions, stopped) = sessions_of_two(&t, &work);
    sessions
        .launch(
            "/work",
            None,
            None,
            None,
            None,
            None,
            false,
            &StartOptions::default(),
            Some(WORK.into()),
        )
        .await
        .unwrap();
    sessions.input("thread-w", said("長い作業")).await;
    assert_eq!(info_by(&sessions, "thread-w").status, SessionStatus::Busy);
    assert_eq!(sessions.sessions_with_account(WORK), ["thread-w"]);

    assert_eq!(sessions.stop_account(WORK).await, 1);
    assert_eq!(*stopped.lock().unwrap(), [WORK]);
    sessions.move_account(WORK, HOME).await;
    until("loaded into the default's", 8000, || {
        t.server.called("thread/resume").len() == 1
    })
    .await;
    assert_eq!(t.server.called("thread/resume")[0]["threadId"], "thread-w");
    assert_eq!(info_by(&sessions, "thread-w").account.as_deref(), Some(HOME));
    assert!(sessions.sessions_with_account(WORK).is_empty());
}

/// The threads loaded again into `server`, in order.
fn resumed(server: &FakeAppServer) -> Vec<Value> {
    server
        .called("thread/resume")
        .iter()
        .map(|p| p["threadId"].clone())
        .collect()
}

/// A session of each account, `home`'s first: both app-servers are connected.
async fn launch_in_both(sessions: &Arc<CodexSessions>) {
    for (account, id) in [(None, THREAD), (Some(WORK.to_string()), "thread-w")] {
        let launched = sessions
            .launch(
                "/work",
                None,
                None,
                None,
                None,
                None,
                false,
                &StartOptions::default(),
                account,
            )
            .await;
        assert_eq!(launched.map(|l| l.thread_id).as_deref(), Ok(id));
    }
}

#[tokio::test]
async fn the_sessions_of_an_account_logged_out_go_on_in_the_default_s_app_server_connected_already() {
    let t = Setup::new();
    let work = work_server(&t, 70);
    let (sessions, _) = sessions_of_two(&t, &work);
    launch_in_both(&sessions).await;
    sessions.input("thread-w", said("長い作業")).await;
    assert_eq!(info_by(&sessions, "thread-w").status, SessionStatus::Busy);

    assert_eq!(sessions.stop_account(WORK).await, 1);
    assert_eq!(info_by(&sessions, "thread-w").status, SessionStatus::Unknown);
    sessions.move_account(WORK, HOME).await;
    until("loaded into the default's", 5000, || {
        info_by(&sessions, "thread-w").status == SessionStatus::Idle
    })
    .await;
    until("the stop told", 5000, || !t.named("StopFailure").is_empty()).await;
    let told = &t.named("StopFailure")[0];
    assert_eq!(
        (told.session_id.as_str(), told.summary.as_deref()),
        ("thread-w", Some(super::STOPPED_BY_SWITCH))
    );

    sessions.input("thread-w", said("続けて")).await;
    until("the input sent", 5000, || t.server.called("turn/start").len() == 1).await;
    let sent = t.server.called("turn/start");
    assert_eq!(sent[0]["threadId"], "thread-w");
    assert_eq!(text_of_input(&sent[0]), "続けて");
    // Once, and not the session that ran there already.
    pause(200).await;
    assert_eq!(resumed(&t.server), ["thread-w"]);
}

#[tokio::test]
async fn a_hibernated_session_with_an_input_waiting_wakes_in_the_connected_app_server_it_is_moved_to() {
    let t = Setup::new();
    let work = work_server(&t, 70);
    let (sessions, _) = sessions_of_two(&t, &work);
    launch_in_both(&sessions).await;
    sessions.input("thread-w", said("最初の発言")).await;
    work.notify(
        "turn/completed",
        json!({ "threadId": "thread-w", "turn": { "id": "turn-1", "status": "completed", "items": [] } }),
    );
    work.notify(
        "thread/status/changed",
        json!({ "threadId": "thread-w", "status": { "type": "idle" } }),
    );
    until("idle", 5000, || {
        info_by(&sessions, "thread-w").status == SessionStatus::Idle
    })
    .await;
    sessions.hibernate_idle(0).await;
    // It could not come back with its own account: the input stays with it.
    work.handle("thread/resume", |_, _| Err("the thread is busy loading".into()));
    sessions.input("thread-w", said("戻ってから送る")).await;
    until("the failed load", 5000, || {
        info_by(&sessions, "thread-w").resume_error.is_some()
    })
    .await;

    assert_eq!(sessions.stop_account(WORK).await, 0);
    sessions.move_account(WORK, HOME).await;
    until("the input sent", 5000, || t.server.called("turn/start").len() == 1).await;
    let sent = t.server.called("turn/start");
    assert_eq!(sent[0]["threadId"], "thread-w");
    assert_eq!(text_of_input(&sent[0]), "戻ってから送る");
    let s = info_by(&sessions, "thread-w");
    assert_eq!((s.hibernation, s.resume_error), (None, None));
    assert_eq!(resumed(&t.server), ["thread-w"]);
}

#[tokio::test]
async fn sessions_that_keep_their_account_are_not_loaded_again_into_its_connected_app_server() {
    let t = Setup::new();
    let work = work_server(&t, 70);
    let (sessions, _) = sessions_of_two(&t, &work);
    launch_in_both(&sessions).await;
    // As after a logout that failed, connected again meanwhile: opening the connection loaded them.
    sessions.move_account(WORK, WORK).await;
    pause(200).await;
    assert!(resumed(&work).is_empty());
    assert_eq!(info_by(&sessions, "thread-w").account.as_deref(), Some(WORK));
}

// ---- chats (chat.rs) ----

/// What a chat's thread/start, thread/resume and thread/fork carry besides their own parameters.
fn with_chat(mut params: Value) -> Value {
    crate::chat::codex_chat_params(&mut params);
    params
}

#[tokio::test]
async fn a_chat_starts_read_only_never_asking_with_live_web_search_without_the_rule_and_is_marked_and_kept() {
    let t = Setup::new();
    assert_eq!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .map(|l| l.thread_id)
            .as_deref(),
        Ok(THREAD)
    );
    assert_eq!(
        t.server.called("thread/start")[0],
        json!({
            "cwd": "/chat", "sandbox": "read-only", "approvalPolicy": "never", "config": { "web_search": "live" },
        })
    );
    assert_eq!(t.info().profile, Some(gasho_protocol::SessionProfile::Chat));
    assert_eq!(serde_json::to_value(t.info()).unwrap()["profile"], "chat");
    assert!(t.sessions.is_chat(THREAD));
    assert_eq!(kept(&t)[0]["profile"], "chat");
    // An ordinary session has neither the settings nor the mark.
    let o = Setup::new();
    o.launch().await;
    assert_eq!(o.info().profile, None);
    assert!(kept(&o)[0].get("profile").is_none());
    assert!(o.server.called("thread/start")[0].get("sandbox").is_none());
}

#[tokio::test]
async fn a_chat_runs_no_command_for_the_shell_its_text_goes_to_the_model() {
    let t = Setup::new();
    assert!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    assert!(t.sessions.input(THREAD, typed("!ls -la")).await.ok);
    assert!(t.server.called("thread/shellCommand").is_empty());
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "!ls -la");
}

#[tokio::test]
async fn a_chat_comes_back_after_hibernation_and_a_restart_with_its_settings_and_its_mark() {
    let t = Setup::new();
    assert!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();

    let again = t.make();
    again.load().await;
    assert_eq!(
        Setup::info_of(&again).profile,
        Some(gasho_protocol::SessionProfile::Chat)
    );
    assert_eq!(again.input(THREAD, said("続き")).await.queued, Some(true));
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    assert_eq!(
        t.server.called("thread/resume")[0],
        with_chat(json!({ "threadId": THREAD, "excludeTurns": true }))
    );
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(
        Setup::info_of(&again).profile,
        Some(gasho_protocol::SessionProfile::Chat)
    );
}

#[tokio::test]
async fn a_fork_of_a_chat_is_a_chat() {
    let t = Setup::new();
    assert!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    assert_eq!(t.sessions.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(
        t.server.called("thread/fork")[0],
        with_chat(json!({ "threadId": THREAD, "excludeTurns": true }))
    );
    assert!(t.sessions.is_chat("fork-1"));
}

#[tokio::test]
async fn a_thread_in_a_chats_folder_is_opened_again_as_a_chat_and_never_with_the_persons_settings() {
    let t = Setup::new();
    let folder = tempfile::tempdir().unwrap();
    let cwd = folder.path().to_string_lossy().into_owned();
    let thread = {
        let cwd = cwd.clone();
        move |p: &Value, _: &crate::codex_rpc::tests::Fake| {
            Ok(json!({
                "thread": { "id": p["threadId"], "cwd": cwd, "status": { "type": "idle" }, "preview": "天気",
                            "createdAt": 100, "updatedAt": 200 },
                "model": "gpt-test",
            }))
        }
    };
    t.server.handle("thread/read", thread.clone());
    t.server.handle("thread/resume", thread);
    let chats = cwd.clone();
    let chat_folder = move |c: &str| c == chats;
    assert_eq!(t.sessions.reopen("old", &chat_folder, None).await.as_deref(), Ok("old"));
    assert_eq!(t.server.called("thread/read")[0], json!({ "threadId": "old" }));
    assert_eq!(
        t.server.called("thread/resume")[0],
        with_chat(json!({ "threadId": "old", "excludeTurns": true }))
    );
    assert!(t.sessions.is_chat("old"));

    // Its folder could not be read first: once opened with the person's settings, it is left again.
    t.server.handle("thread/read", |_, _| Err("cannot read".into()));
    assert!(
        t.sessions
            .reopen("other", &chat_folder, None)
            .await
            .unwrap_err()
            .contains("チャットの設定で開けませんでした")
    );
    assert_eq!(
        t.server.called("thread/unsubscribe"),
        vec![json!({ "threadId": "other" })]
    );
    assert!(!t.sessions.has("other"));
}

// ---- the figures of a reply (visuals.rs) ----

/// Gasho's MCP server in a thread's config, as the tests' options give it, with the figures' tools.
fn with_gasho_mcp(params: Value) -> Value {
    with_gasho_tools(params, "visuals")
}

/// The same, with the tools `tools` (the words of `--tools`).
fn with_gasho_tools(mut params: Value, tools: &str) -> Value {
    if !params.get("config").is_some_and(Value::is_object) {
        params["config"] = json!({});
    }
    params["config"]["mcp_servers.gasho"] =
        json!({ "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", tools] });
    params
}

#[tokio::test]
async fn a_thread_has_gashos_mcp_server_with_the_figures_tools_and_the_paragraph_also_when_kept_without_them() {
    // Without the figures' tools (as an older gasho-daemon started it): neither.
    let off = Setup::new();
    off.launch().await;
    assert_eq!(
        off.server.called("thread/start")[0],
        json!({ "cwd": "/work", "developerInstructions": "RULE" })
    );
    assert!(kept(&off)[0].get("visuals").is_none());

    let t = Setup::new();
    t.visuals.store(true, Ordering::SeqCst);
    t.launch().await;
    assert_eq!(
        t.server.called("thread/start")[0],
        with_gasho_mcp(json!({ "cwd": "/work", "developerInstructions": "RULE+VISUALS" }))
    );
    assert_eq!(kept(&t)[0]["visuals"], true);
    // The thread kept without them is given them when it is loaded again and in its forks, as a thread started now is.
    off.visuals.store(true, Ordering::SeqCst);
    off.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&off, "turn-1").await;
    off.sessions.hibernate_idle(0).await;
    off.server.drop_clients();
    let again = off.make();
    again.load().await;
    assert_eq!(again.input(THREAD, said("続き")).await.queued, Some(true));
    until("loaded again", 5000, || off.server.called("thread/resume").len() == 1).await;
    assert_eq!(
        off.server.called("thread/resume")[0],
        with_gasho_mcp(json!({ "threadId": THREAD, "excludeTurns": true }))
    );
    assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(
        off.server.called("thread/fork")[0],
        with_gasho_mcp(json!({ "threadId": THREAD, "excludeTurns": true }))
    );
}

#[tokio::test]
async fn a_chat_has_gashos_mcp_server_with_the_figures_tools_and_their_paragraph_alone() {
    let t = Setup::new();
    t.visuals.store(true, Ordering::SeqCst);
    t.server.handle("config/read", |_, _| {
        Ok(json!({ "config": { "developer_instructions": "日本語で答える。" }, "origins": {} }))
    });
    assert!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    let mut expected = with_gasho_mcp(with_chat(json!({ "cwd": "/chat" })));
    expected["developerInstructions"] = json!(format!("日本語で答える。\n\n{}", crate::visuals::RULE_TEXT));
    assert_eq!(t.server.called("thread/start")[0], expected);
}

// ---- the steps of a piece of work (steps.rs) ----

#[tokio::test]
async fn a_thread_has_set_steps_and_the_paragraph_and_one_kept_with_fewer_tools_is_given_them_again() {
    let t = Setup::new();
    t.steps.store(true, Ordering::SeqCst);
    t.launch().await;
    assert_eq!(
        t.server.called("thread/start")[0],
        with_gasho_tools(
            json!({ "cwd": "/work", "developerInstructions": "RULE+STEPS" }),
            "steps"
        )
    );
    assert_eq!(kept(&t)[0]["steps"], true);
    assert!(kept(&t)[0].get("visuals").is_none());
    // Kept with set_steps alone (an older gasho-daemon gave no more): loaded again and forked with every tool a
    // thread started now has.
    t.visuals.store(true, Ordering::SeqCst);
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = t.make();
    again.load().await;
    assert_eq!(again.input(THREAD, said("続き")).await.queued, Some(true));
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    assert_eq!(
        t.server.called("thread/resume")[0],
        with_gasho_tools(json!({ "threadId": THREAD, "excludeTurns": true }), "visuals,steps")
    );
    assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(
        t.server.called("thread/fork")[0],
        with_gasho_tools(json!({ "threadId": THREAD, "excludeTurns": true }), "visuals,steps")
    );

    // Both: every tool, and both paragraphs.
    let both = Setup::new();
    both.visuals.store(true, Ordering::SeqCst);
    both.steps.store(true, Ordering::SeqCst);
    both.launch().await;
    assert_eq!(
        both.server.called("thread/start")[0],
        with_gasho_tools(
            json!({ "cwd": "/work", "developerInstructions": "RULE+VISUALS+STEPS" }),
            "visuals,steps"
        )
    );
}

#[tokio::test]
async fn a_chat_has_set_steps_and_its_paragraph_alone() {
    let t = Setup::new();
    t.steps.store(true, Ordering::SeqCst);
    t.server.handle("config/read", |_, _| {
        Ok(json!({ "config": { "developer_instructions": "日本語で答える。" }, "origins": {} }))
    });
    assert!(
        t.sessions
            .launch(
                "/chat",
                None,
                None,
                None,
                None,
                None,
                true,
                &StartOptions::default(),
                None
            )
            .await
            .is_ok()
    );
    let mut expected = with_gasho_tools(with_chat(json!({ "cwd": "/chat" })), "steps");
    expected["developerInstructions"] = json!(format!("日本語で答える。\n\n{}", crate::steps::RULE_TEXT));
    assert_eq!(t.server.called("thread/start")[0], expected);
}

// 4rtofl/Gasho.Daemon#430, 10
#[tokio::test]
async fn a_thread_has_the_browser_tools_only_if_its_start_asked_and_keeps_them() {
    let asked = |browser| StartOptions {
        browser,
        ..StartOptions::default()
    };
    for (chat, browser, given) in [(false, true, true), (false, false, false), (true, true, false)] {
        let t = Setup::new();
        let launched = t
            .sessions
            .launch("/work", None, None, None, None, None, chat, &asked(browser), None)
            .await;
        assert!(launched.is_ok());
        let start = t.server.called("thread/start")[0].clone();
        let words = &start["config"]["mcp_servers.gasho"]["args"][2];
        assert_eq!(*words == json!("browser"), given, "{start}");
        assert_eq!(t.sessions.has_browser(THREAD), given);
        if chat {
            continue;
        }
        t.sessions.input(THREAD, said("最初の発言")).await;
        finish_turn(&t, "turn-1").await;
        t.sessions.hibernate_idle(0).await;
        t.server.drop_clients();
        let again = t.make();
        again.load().await;
        assert_eq!(again.has_browser(THREAD), given);
        assert_eq!(again.input(THREAD, said("続き")).await.queued, Some(true));
        until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
        assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
        assert_eq!(again.has_browser("fork-1"), given);
        for call in ["thread/resume", "thread/fork"] {
            let params = t.server.called(call)[0].clone();
            let words = &params["config"]["mcp_servers.gasho"]["args"][2];
            assert_eq!(*words == json!("browser"), given, "{call}: {params}");
        }
    }
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ----

/// A finished call of g2_check on `server`, as the app-server lists it.
fn checked(id: &str, server: &str, source: &str) -> Value {
    json!({ "type": "mcpToolCall", "id": id, "server": server, "tool": "g2_check", "status": "completed",
        "arguments": { "source": source },
        "result": { "content": [{ "type": "text", "text": crate::g2::check::answer(source).0 }] } })
}

fn said_with_card(id: &str, source: &str) -> Value {
    json!({ "type": "agentMessage", "id": id, "text": crate::g2::tests::reply(source) })
}

/// The texts of the cards of the entry `uuid`.
fn sources_of(entries: &[TranscriptEntry], uuid: &str) -> Vec<String> {
    let e = entries.iter().find(|e| e.uuid == uuid).expect(uuid);
    crate::g2::tests::cards_of(e).into_iter().map(|c| c.0).collect()
}

#[tokio::test]
async fn the_cards_of_a_thread_are_read_from_its_items_live_and_opened_again_and_in_its_forks() {
    use crate::g2::tests::{BIKE, CHOOSE};
    let t = Setup::new();
    t.launch().await;
    let page = async |s: &Arc<CodexSessions>, id: &str| {
        let (entries, _, _, error) = s.page(id, None, 100).await;
        assert_eq!(error, None);
        entries
    };
    page(&t.sessions, THREAD).await;
    // As they come. Another server's g2_check gives no card.
    for item in [
        checked("i1", "gasho", BIKE),
        checked("i2", "other", CHOOSE),
        said_with_card("m1", BIKE),
        said_with_card("m2", CHOOSE),
    ] {
        t.server.notify("item/completed", json!({ "item": item }));
    }
    until("the replies", 5000, || t.appended().contains(&"m2".to_string())).await;
    let told = t.appended.lock().unwrap().clone();
    assert_eq!(sources_of(&told, "m1"), [BIKE]);
    assert_eq!(sources_of(&told, "m2"), Vec::<String>::new());
    assert_eq!(sources_of(&page(&t.sessions, THREAD).await, "m1"), [BIKE]);

    // Read again from Codex: after a restart, and in a fork.
    t.server.handle("thread/turns/list", |_, _| {
        Ok(json!({ "data": [{ "id": "t1", "status": "completed" }], "nextCursor": null }))
    });
    t.server.handle("thread/items/list", |_, _| {
        let items = [
            checked("i1", "gasho", BIKE),
            said_with_card("m1", BIKE),
            said_with_card("m2", CHOOSE),
        ];
        let data: Vec<Value> = items.iter().map(|i| json!({ "turnId": "t1", "item": i })).collect();
        Ok(json!({ "data": data, "nextCursor": null }))
    });
    let again = t.make();
    again.load().await;
    until("loaded", 5000, || !again.sessions().is_empty()).await;
    let entries = page(&again, THREAD).await;
    assert_eq!(sources_of(&entries, "m1"), [BIKE]);
    assert_eq!(sources_of(&entries, "m2"), Vec::<String>::new());
    assert_eq!(again.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(sources_of(&page(&again, "fork-1").await, "m1"), [BIKE]);
}

/// No page is read here: the reply is read with its turn alone, as gasho-daemon starts again.
#[tokio::test]
async fn a_reply_codex_wrote_while_gasho_daemon_was_away_has_its_cards() {
    use crate::g2::tests::{BIKE, CHOOSE};
    let t = Setup::new();
    working(&t).await;
    the_turn_is(&t, "completed");
    t.server.handle("thread/items/list", |_, _| {
        let items = [
            checked("i1", "gasho", BIKE),
            said_with_card("m2", BIKE),
            said_with_card("m3", CHOOSE),
        ];
        let data: Vec<Value> = items.iter().map(|i| json!({ "turnId": "turn-1", "item": i })).collect();
        Ok(json!({ "data": data, "nextCursor": null }))
    });
    started_again(&t, &t.sessions).await;
    until("the replies", 5000, || t.appended().contains(&"m3".to_string())).await;
    let told = t.appended.lock().unwrap().clone();
    assert_eq!(sources_of(&told, "m2"), [BIKE]);
    assert_eq!(sources_of(&told, "m3"), Vec::<String>::new());
}

#[tokio::test]
async fn a_thread_whose_start_asked_for_the_cards_has_their_tools_and_keeps_them() {
    let t = Setup::new();
    t.visuals.store(true, Ordering::SeqCst);
    let options = StartOptions {
        g2rusl: true,
        ..StartOptions::default()
    };
    t.sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(
        t.server.called("thread/start")[0],
        with_gasho_tools(
            json!({ "cwd": "/work", "developerInstructions": "RULE+VISUALS" }),
            "visuals,g2rusl"
        )
    );
    assert_eq!(kept(&t)[0]["g2rusl"], true);
    assert!(t.sessions.has_g2rusl(THREAD) && !t.sessions.has_tables(THREAD));
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = t.make();
    again.load().await;
    again.input(THREAD, said("続き")).await;
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    assert_eq!(
        t.server.called("thread/resume")[0],
        with_gasho_tools(json!({ "threadId": THREAD, "excludeTurns": true }), "visuals,g2rusl")
    );
}

// ---- 「回答を簡略化」 ----

#[tokio::test]
async fn while_replies_are_to_be_simple_codex_is_told_so_before_each_message_and_the_message_is_as_typed() {
    let t = Setup::new();
    t.launch().await;
    let simply = |text: &str, on: Option<bool>| CodexInput {
        simplify: on,
        ..said(text)
    };
    let told = || t.server.called("thread/inject_items");
    t.sessions.input(THREAD, simply("一つめ", Some(true))).await;
    assert_eq!(told().len(), 1);
    assert_eq!(told()[0]["threadId"], THREAD);
    assert_eq!(told()[0]["items"][0]["role"], "developer");
    assert_eq!(told()[0]["items"][0]["content"][0]["text"], crate::g2::simplify::TOLD);
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "一つめ");
    assert_eq!(t.info().simplify, Some(true));
    assert_eq!(kept(&t)[0]["simplify"], true);
    finish_turn(&t, "turn-1").await;
    // On until it is turned off.
    t.sessions.input(THREAD, simply("二つめ", None)).await;
    assert_eq!(told().len(), 2);
    finish_turn(&t, "turn-2").await;
    t.sessions.input(THREAD, simply("三つめ", Some(false))).await;
    assert_eq!((told().len(), t.server.called("turn/start").len()), (2, 3));
    assert_eq!(t.info().simplify, None);
    finish_turn(&t, "turn-3").await;
    // A Codex that cannot be told: the message goes, and it does not show as on.
    t.server
        .handle("thread/inject_items", |_, _| Err("unknown method".into()));
    assert!(t.sessions.input(THREAD, simply("四つめ", Some(true))).await.ok);
    assert_eq!(t.server.called("turn/start").len(), 4);
    assert_eq!(t.info().simplify, None);
}

// ---- the Gassho mode (4rtofl/Gasho.Daemon#651) ----

fn in_the_mode(text: &str, on: Option<bool>) -> CodexInput {
    CodexInput {
        gassho_mode: on,
        ..said(text)
    }
}

/// The rules of the Gassho mode given to the threads, each as (the thread, its text), in the order they were.
fn modes_told(t: &Setup) -> Vec<(String, String)> {
    let all = t.server.called("thread/inject_items");
    all.iter()
        .map(|p| {
            assert_eq!(p["items"][0]["role"], "developer");
            let text = p["items"][0]["content"][0]["text"].as_str().unwrap();
            (p["threadId"].as_str().unwrap().to_string(), text.to_string())
        })
        .collect()
}

fn told_to(thread: &str, rule: &str) -> (String, String) {
    (thread.into(), rule.into())
}

#[tokio::test]
async fn codex_is_told_of_the_gassho_mode_once_as_it_is_turned_on_and_once_as_it_is_turned_off() {
    use crate::gassho_mode::{OFF_RULE, ON_RULE_KEPT};
    let t = Setup::new();
    t.launch().await;
    let mut expected = Vec::new();
    for (n, (on, told)) in [
        (None, None),
        (Some(false), None),
        (Some(true), Some(ON_RULE_KEPT)),
        (Some(true), None),
        (None, None),
        (Some(false), Some(OFF_RULE)),
        (Some(false), None),
        (None, None),
        (Some(true), Some(ON_RULE_KEPT)),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("発言 {n}");
        assert!(t.sessions.input(THREAD, in_the_mode(&text, on)).await.ok);
        expected.extend(told.map(|rule| told_to(THREAD, rule)));
        assert_eq!(modes_told(&t), expected, "{n}");
        // The message goes as it was typed, after what is told.
        assert_eq!(text_of_input(&t.server.called("turn/start")[n]), text);
        finish_turn(&t, &format!("turn-{}", n + 1)).await;
    }
    let order = t.server.order(&["thread/inject_items", "turn/start"]);
    assert_eq!(order[2..4], ["thread/inject_items", "turn/start"]);
}

#[tokio::test]
async fn a_gassho_mode_codex_could_not_be_told_of_leaves_the_message_to_go_and_is_told_with_the_next() {
    use crate::gassho_mode::{OFF_RULE, ON_RULE_KEPT};
    let t = Setup::new();
    t.launch().await;
    let mut turn = 0;
    for (on, rule) in [(true, ON_RULE_KEPT), (false, OFF_RULE)] {
        let before = modes_told(&t).len();
        t.server
            .handle("thread/inject_items", |_, _| Err("unknown method".into()));
        turn += 1;
        assert!(t.sessions.input(THREAD, in_the_mode("断られる", Some(on))).await.ok);
        assert_eq!(t.server.called("turn/start").len(), turn);
        finish_turn(&t, &format!("turn-{turn}")).await;
        t.server.handle("thread/inject_items", |_, _| Ok(json!({})));
        for text in ["もう一度", "その次"] {
            turn += 1;
            assert!(t.sessions.input(THREAD, in_the_mode(text, None)).await.ok);
            // The one refused, and the one taken: no more.
            assert_eq!(modes_told(&t)[before..], [told_to(THREAD, rule), told_to(THREAD, rule)]);
            finish_turn(&t, &format!("turn-{turn}")).await;
        }
    }
}

#[tokio::test]
async fn a_command_for_the_shell_tells_codex_nothing_of_the_gassho_mode_and_the_message_after_it_does() {
    let t = Setup::new();
    t.launch().await;
    for (n, text) in ["!ls", "/compact"].into_iter().enumerate() {
        let command = CodexInput {
            gassho_mode: Some(true),
            ..typed(text)
        };
        assert!(t.sessions.input(THREAD, command).await.ok);
        assert!(modes_told(&t).is_empty());
        finish_turn(&t, &format!("command-{n}")).await;
    }
    t.sessions.input(THREAD, said("一つめ")).await;
    assert_eq!(modes_told(&t), [told_to(THREAD, crate::gassho_mode::ON_RULE_KEPT)]);
}

#[tokio::test]
async fn what_codex_was_told_of_the_gassho_mode_is_kept_over_a_restart_and_in_a_fork() {
    use crate::gassho_mode::{OFF_RULE, ON_RULE_KEPT};
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, in_the_mode("一つめ", Some(true))).await;
    finish_turn(&t, "turn-1").await;
    assert_eq!(
        (&kept(&t)[0]["gasshoMode"], &kept(&t)[0]["gasshoTold"]),
        (&json!(true), &json!(true))
    );
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = t.make();
    again.load().await;
    again.input(THREAD, said("続き")).await;
    until("the message", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(modes_told(&t), [told_to(THREAD, ON_RULE_KEPT)]);

    // The copy has what the thread was told in its conversation: not told again, and told when it is turned off.
    assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(
        (&kept(&t)[1]["gasshoMode"], &kept(&t)[1]["gasshoTold"]),
        (&json!(true), &json!(true))
    );
    again.input("fork-1", in_the_mode("写しへ", Some(false))).await;
    until("the message", 5000, || t.server.called("turn/start").len() == 3).await;
    assert_eq!(
        modes_told(&t),
        [told_to(THREAD, ON_RULE_KEPT), told_to("fork-1", OFF_RULE)]
    );
}

/// Whether the thread is in the Gassho mode, and whether its conversation has the rule.
fn mode_of(s: &CodexSessions, id: &str) -> (bool, bool) {
    let t = &s.lock().threads[id];
    (t.gassho_mode, t.gassho_told)
}

fn set_mode(s: &CodexSessions, on: bool) {
    let mut inner = s.lock();
    let t = inner.threads.get_mut(THREAD).unwrap();
    (t.gassho_mode, t.gassho_told) = (on, on);
}

#[tokio::test]
async fn a_fork_has_the_gassho_mode_of_the_conversation_copied_though_the_thread_is_switched_before_it_is_a_session() {
    for on in [true, false] {
        let t = Setup::new();
        t.launch().await;
        set_mode(&t.sessions, on);
        // Codex has copied the thread, and the copy is being named.
        let sessions = t.sessions.clone();
        t.server.handle("thread/name/set", move |_, _| {
            set_mode(&sessions, !on);
            Ok(json!({}))
        });
        assert_eq!(t.sessions.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
        assert_eq!(mode_of(&t.sessions, THREAD), (!on, !on));
        assert_eq!(mode_of(&t.sessions, "fork-1"), (on, on));
    }
}

#[tokio::test]
async fn a_thread_being_told_of_the_gassho_mode_is_copied_once_it_is_known_whether_codex_took_it() {
    let t = Setup::new();
    t.launch().await;
    let telling = t.sessions.gassho_telling(THREAD);
    let held = telling.lock().await;
    let sessions = t.sessions.clone();
    let fork = tokio::spawn(async move { sessions.fork(THREAD, "コピー", None).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(t.server.called("thread/fork").is_empty());
    set_mode(&t.sessions, true);
    drop(held);
    assert_eq!(fork.await.unwrap().as_deref(), Ok("fork-1"));
    assert_eq!(mode_of(&t.sessions, "fork-1"), (true, true));
}

#[tokio::test]
async fn a_thread_started_in_the_gassho_mode_is_told_with_its_first_message_and_another_is_not() {
    for on in [true, false] {
        let t = Setup::new();
        let options = StartOptions {
            gassho_mode: on,
            ..StartOptions::default()
        };
        t.sessions
            .launch("/work", None, None, None, None, None, false, &options, None)
            .await
            .unwrap();
        assert!(modes_told(&t).is_empty());
        t.sessions.input(THREAD, said("一つめ")).await;
        assert_eq!(modes_told(&t).len(), usize::from(on));
    }
}

/// 4rtofl/Gasho.Daemon#410: what was said while the connection was gone is read beside what comes on the new one.
#[tokio::test]
async fn what_a_thread_appends_waits_for_what_it_appended_before() {
    let t = Setup::new();
    t.launch().await;
    let serial = t.sessions.lock().threads[THREAD].serial;
    // One before it, whose cards are being checked.
    let before = t.sessions.lock().threads.get_mut(THREAD).unwrap().order.place();
    let entry = crate::g2::cards::assistant_for_tests(vec![TranscriptBlock::Text {
        text: "あとの文".into(),
        cards: None,
    }]);
    let sent = || {
        let all = t.appended.lock().unwrap();
        all.iter().filter(|e| e.uuid == "a").count()
    };
    let sessions = t.sessions.clone();
    let appending = std::thread::spawn(move || sessions.appended(THREAD, serial, vec![entry]));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(sent(), 0);
    drop(before);
    appending.join().unwrap();
    assert_eq!(sent(), 1);
}

// ---- the orchestration tools (orchestration.rs) ----

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn a_thread_has_the_orchestration_tools_when_its_start_asks_and_again_when_loaded_again_and_in_its_forks() {
    // Not asked for: as before.
    let off = Setup::new();
    off.launch().await;
    assert_eq!(
        off.server.called("thread/start")[0],
        json!({ "cwd": "/work", "developerInstructions": "RULE" })
    );
    assert!(kept(&off)[0].get("orchestration").is_none());
    assert_eq!(off.sessions.orchestration(THREAD), None);

    let mut t = Setup::new();
    let keys = Arc::new(crate::session_args::tests::OneKey::default());
    let keyed = |t: &Setup| {
        let mut o = t.options();
        o.screen_keys = Some(keys.clone());
        CodexSessions::new(o)
    };
    t.sessions = keyed(&t);
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    t.sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let server = json!({
        "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", "orchestration"],
        "env": { "GASHO_SCREEN_KEY": "the-key", "GASHO_SCREEN_SOCKET": "/state/control.sock" },
        "default_tools_approval_mode": "approve", "tool_timeout_sec": crate::senju::tools::TOOL_TIMEOUT.as_secs(),
    });
    let start = t.server.called("thread/start")[0].clone();
    assert_eq!(start["developerInstructions"], "RULE+ORCHESTRATION");
    assert_eq!(start["config"]["mcp_servers.gasho"], server);
    assert_eq!(kept(&t)[0]["orchestration"], true);
    assert_eq!(t.sessions.orchestration(THREAD), Some(true));
    assert_eq!(keys.bound(), [THREAD]);

    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = keyed(&t);
    again.load().await;
    assert_eq!(again.orchestration(THREAD), Some(true));
    again.input(THREAD, said("続き")).await;
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    assert_eq!(
        t.server.called("thread/resume")[0]["config"]["mcp_servers.gasho"],
        server
    );
    assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(t.server.called("thread/fork")[0]["config"]["mcp_servers.gasho"], server);
    assert_eq!(again.orchestration("fork-1"), Some(true));
}

#[tokio::test]
async fn a_subtask_has_its_sandbox_and_approvals_when_it_starts_is_loaded_again_and_is_forked() {
    let mut t = Setup::new();
    t.server.handle("config/read", |_, _| {
        Ok(json!({ "config": { "mcp_servers": { "github": { "command": "x" } } } }))
    });
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Edit,
            isolation: Isolation::Worktree,
            foreign: true,
            elsewhere: true,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    };
    t.sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let kept = |params: &Value| {
        assert_eq!(params["sandbox"], "workspace-write", "{params}");
        assert_eq!(
            (&params["approvalPolicy"], &params["approvalsReviewer"]),
            (&json!("on-request"), &json!("user"))
        );
        assert_eq!(params["config"]["mcp_servers.github.enabled"], false);
        assert_eq!(params["config"]["sandbox_workspace_write.network_access"], false);
        // 4rtofl/Gasho.Daemon#551
        let trust = &params["config"]["projects"]["/work"]["trust_level"];
        assert_eq!(trust, "untrusted", "{params}");
    };
    kept(&t.server.called("thread/start")[0]);

    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    t.sessions = t.make();
    t.sessions.load().await;
    t.sessions.input(THREAD, said("続き")).await;
    until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
    kept(&t.server.called("thread/resume")[0]);
    assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
    kept(&t.server.called("thread/fork")[0]);
    assert_eq!(t.sessions.subtask("fork-1"), options.subtask);
}

/// git in `dir`, with none of the machine's config.
fn git(dir: &Path, args: &[&str]) {
    let done = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

/// A repository `repo` with a worktree `tree`, in a folder of their own (its real path).
fn repo_and_tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let top = std::fs::canonicalize(dir.path()).unwrap();
    let repo = top.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);
    git(&repo, &["worktree", "add", "-q", "../tree"]);
    (dir, top)
}

/// A subtask of another agent's session, in the repository of that session.
fn in_its_repository(access: Access, isolation: Isolation) -> StartOptions {
    StartOptions {
        subtask: Some(Subtask {
            access,
            isolation,
            foreign: true,
            elsewhere: false,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    }
}

/// Has config/read answer that the person has said `trust` of `folder`; nothing of any without one.
fn said_of(t: &Setup, folder: Option<&Path>, trust: &str) {
    let projects = folder.map(|f| json!({ f.to_string_lossy(): { "trust_level": trust } }));
    let config = json!({ "config": { "projects": projects } });
    t.server.handle("config/read", move |_, _| Ok(config.clone()));
}

/// Whether the params of a thread in `cwd` say that it is not trusted.
fn told_untrusted(params: &Value, cwd: &Path) -> bool {
    let trust = params
        .pointer("/config/projects")
        .and_then(|p| p.get(&*cwd.to_string_lossy()));
    if let Some(trust) = trust {
        assert_eq!(*trust, json!({ "trust_level": "untrusted" }));
    }
    trust.is_some()
}

async fn launch_in(t: &Setup, cwd: &Path, options: &StartOptions) {
    t.sessions
        .launch(
            &cwd.to_string_lossy(),
            None,
            None,
            None,
            None,
            None,
            false,
            options,
            None,
        )
        .await
        .unwrap();
}

// 4rtofl/Gasho.Daemon#595
#[tokio::test]
async fn a_subtask_that_changes_files_leaves_its_repository_untrusted_unless_the_person_has_said_of_it() {
    let (_dir, top) = repo_and_tree();
    let (repo, tree) = (top.join("repo"), top.join("tree"));
    let writes = || in_its_repository(Access::Auto, Isolation::Worktree);
    for (options, folder, trust, told) in [
        (writes(), None, "", true),
        (in_its_repository(Access::Edit, Isolation::Worktree), None, "", true),
        // What is said of another folder is not said of this one, though it is above it.
        (writes(), Some(&top), "trusted", true),
        // Codex keeps it under the repository's main folder, whichever worktree it was asked in.
        (writes(), Some(&repo), "trusted", false),
        (writes(), Some(&repo), "untrusted", false),
        (writes(), Some(&tree), "trusted", false),
        // Codex saves nothing of a folder it only reads.
        (in_its_repository(Access::Auto, Isolation::Read), None, "", false),
        (in_its_repository(Access::Ask, Isolation::Worktree), None, "", false),
        // The person's own session.
        (StartOptions::default(), None, "", false),
    ] {
        let t = Setup::new();
        said_of(&t, folder.map(PathBuf::as_path), trust);
        launch_in(&t, &tree, &options).await;
        let start = &t.server.called("thread/start")[0];
        assert_eq!(
            told_untrusted(start, &tree),
            told,
            "{folder:?} {trust} {:?}: {start}",
            options.subtask
        );
    }
}

// As Codex 0.180.0 was seen to look it up (4rtofl/Gasho.Daemon#599).
#[tokio::test]
async fn the_trust_of_a_repository_is_looked_up_where_codex_does_whatever_the_shape_of_the_repository() {
    let (_dir, top) = repo_and_tree();
    git(&top, &["init", "-q", "super"]);
    git(&top.join("super"), &["submodule", "add", "-q", "../repo", "sub"]);
    git(&top.join("super/sub"), &["worktree", "add", "-q", "../../of-sub"]);
    git(&top, &["clone", "-q", "--bare", "repo", "bare.git"]);
    git(&top.join("bare.git"), &["worktree", "add", "-q", "../of-bare"]);
    for (repo, data, tree) in [("beside", "beside/data", "of-beside"), ("apart", "data", "of-apart")] {
        std::fs::create_dir(top.join(repo)).unwrap();
        git(&top, &["init", "-q", "--separate-git-dir", data, repo]);
        git(&top.join(repo), &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&top.join(repo), &["worktree", "add", "-q", &format!("../{tree}")]);
    }
    for (cwd, folder, told) in [
        // A submodule and its worktrees: nothing but the folder itself.
        ("of-sub", "super/sub", true),
        ("of-sub", "super/.git/modules/sub", true),
        ("of-sub", "super", true),
        ("of-sub", "of-sub", false),
        ("super/sub", "super", true),
        ("super/sub", "super/sub", false),
        ("of-bare", "bare.git", true),
        // Its git folder is in the repository's own, or is not.
        ("of-beside", "beside", false),
        ("of-apart", "apart", true),
        ("of-apart", "data", true),
    ] {
        let t = Setup::new();
        said_of(&t, Some(&top.join(folder)), "trusted");
        let cwd = top.join(cwd);
        launch_in(&t, &cwd, &in_its_repository(Access::Auto, Isolation::Worktree)).await;
        let start = &t.server.called("thread/start")[0];
        assert_eq!(told_untrusted(start, &cwd), told, "{folder}: {start}");
    }
}

#[tokio::test]
async fn a_subtask_loaded_again_or_forked_is_told_of_the_trust_of_its_repository_as_when_it_started() {
    let (_dir, top) = repo_and_tree();
    let (repo, tree) = (top.join("repo"), top.join("tree"));
    for (folder, told) in [(None, true), (Some(&*repo), false)] {
        let mut t = Setup::new();
        said_of(&t, folder, "trusted");
        let cwd = tree.clone();
        t.server.handle("thread/resume", move |p, _| {
            let thread = json!({ "id": p["threadId"], "cwd": cwd, "status": { "type": "idle" }, "createdAt": 100, "updatedAt": 200 });
            Ok(json!({ "thread": thread, "model": "gpt-test" }))
        });
        launch_in(&t, &tree, &in_its_repository(Access::Edit, Isolation::Worktree)).await;
        t.sessions.input(THREAD, said("最初の発言")).await;
        finish_turn(&t, "turn-1").await;
        t.sessions.hibernate_idle(0).await;
        t.server.drop_clients();
        t.sessions = t.make();
        t.sessions.load().await;
        t.sessions.input(THREAD, said("続き")).await;
        until("loaded again", 5000, || t.server.called("thread/resume").len() == 1).await;
        assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let params = &t.server.called(method)[0];
            assert_eq!(params["sandbox"], "workspace-write", "{method}: {params}");
            assert_eq!(told_untrusted(params, &tree), told, "{method}: {params}");
        }
    }
}

// 4rtofl/Gasho.Daemon#507
#[tokio::test]
async fn a_subtask_without_an_effort_level_starts_at_its_models_own_and_not_at_the_persons() {
    let t = Setup::new();
    t.server.handle("config/read", |_, _| {
        Ok(json!({ "config": { "model": "gpt-a", "model_reasoning_effort": "high" } }))
    });
    t.server.handle("model/list", |_, _| {
        let efforts = json!([{ "reasoningEffort": "low" }, { "reasoningEffort": "medium" }, { "reasoningEffort": "high" }]);
        Ok(json!({ "data": [
            { "id": "gpt-a", "model": "gpt-a", "isDefault": true, "supportedReasoningEfforts": efforts, "defaultReasoningEffort": "medium" },
            { "id": "gpt-b", "model": "gpt-b", "supportedReasoningEfforts": efforts, "defaultReasoningEffort": "low" },
        ] }))
    });
    let subtask = StartOptions {
        subtask: Some(Subtask {
            access: Access::Auto,
            isolation: Isolation::Worktree,
            foreign: false,
            elsewhere: false,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    };
    let defaults = AgentDefault {
        model: None,
        effort: Some("high".into()),
    };
    for (options, effort, starts_at) in [
        (&subtask, None, "low"),
        (&subtask, Some("medium"), "medium"),
        (&StartOptions::default(), None, "high"),
    ] {
        t.sessions
            .launch(
                "/work",
                None,
                effort,
                Some("gpt-b"),
                Some(&defaults),
                None,
                false,
                options,
                None,
            )
            .await
            .unwrap();
        let start = t.server.called("thread/start").pop().unwrap();
        assert_eq!(
            (&start["model"], &start["config"]["model_reasoning_effort"]),
            (&json!("gpt-b"), &json!(starts_at))
        );
    }
}

#[tokio::test]
async fn a_subtask_is_not_started_without_knowing_the_mcp_servers_it_goes_without() {
    let t = Setup::new();
    t.server.handle("config/read", |_, _| Err("no config".into()));
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Read,
            isolation: Isolation::Read,
            foreign: true,
            elsewhere: false,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    };
    let r = t
        .sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await;
    assert!(r.err().unwrap().contains("no config"));
    assert!(t.server.called("thread/start").is_empty());
}

#[tokio::test]
async fn how_far_a_thread_goes_is_what_codex_says_of_its_sandbox_now() {
    let t = Setup::new();
    t.server.handle("thread/start", |_, _| {
        Ok(
            json!({ "thread": { "id": THREAD, "status": { "type": "idle" } }, "model": "gpt-test",
            "sandbox": { "type": "workspaceWrite" }, "approvalPolicy": "on-request" }),
        )
    });
    assert_eq!(t.sessions.access(THREAD), Access::Read);
    t.launch().await;
    assert_eq!(t.sessions.access(THREAD), Access::Edit);
    let settings = |sandbox: &str| json!({ "threadSettings": { "sandboxPolicy": { "type": sandbox }, "approvalPolicy": "never" } });
    for (sandbox, access) in [("dangerFullAccess", Access::Auto), ("readOnly", Access::Read)] {
        t.server.notify("thread/settings/updated", settings(sandbox));
        until("the settings", 5000, || t.sessions.access(THREAD) == access).await;
    }
}

// ---- what an input switches: Fast, Plan, a goal and the orchestration tools (4rtofl/Gasho.Daemon#585) ----

const SETTINGS: &str = "thread/settings/update";

/// Codex's list of models, of which only "gpt-a" has Fast (as model/list of 0.180.0 tells it), and threads that start
/// on it.
fn list_fast_models(t: &Setup) {
    t.server.handle("model/list", |_, _| {
        Ok(json!({ "data": [
            { "id": "gpt-a", "model": "gpt-a", "displayName": "GPT-A",
              "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "high" }],
              "serviceTiers": [{ "id": "priority", "name": "Fast", "description": "1.5x speed" }] },
            { "id": "gpt-b", "model": "gpt-b", "displayName": "GPT-B",
              "supportedReasoningEfforts": [{ "reasoningEffort": "high" }], "serviceTiers": [] },
        ], "nextCursor": null }))
    });
    t.server.handle("thread/start", |p, _| {
        let thread = json!({ "id": THREAD, "cwd": p["cwd"], "status": { "type": "idle" }, "name": null });
        Ok(json!({ "thread": thread, "model": "gpt-a", "reasoningEffort": "high" }))
    });
}

/// A thread on "gpt-a", with the models read.
async fn on_a_fast_model() -> Setup {
    let t = Setup::new();
    list_fast_models(&t);
    t.launch().await;
    until("the models", 5000, || t.sessions.models().is_some()).await;
    t
}

fn fast(text: &str, on: bool) -> CodexInput {
    CodexInput {
        fast: Some(on),
        ..said(text)
    }
}

fn plan(text: &str, on: bool) -> CodexInput {
    CodexInput {
        plan: Some(on),
        ..said(text)
    }
}

fn goal(text: &str) -> CodexInput {
    CodexInput {
        goal: true,
        ..said(text)
    }
}

fn orchestration(text: &str, on: bool) -> CodexInput {
    CodexInput {
        orchestration: Some(on),
        ..said(text)
    }
}

#[tokio::test]
async fn an_input_switches_the_thread_to_fast_and_back_and_it_shows() {
    let t = on_a_fast_model().await;
    let of_models: Vec<_> = t.sessions.models().unwrap().iter().map(|m| m.fast).collect();
    assert_eq!(of_models, [Some(true), None]);
    assert_eq!(t.info().fast, None);

    went(&t.sessions.input(THREAD, fast("一つめ", true)).await);
    assert_eq!(
        t.server.called(SETTINGS),
        [json!({ "threadId": THREAD, "serviceTier": "priority" })]
    );
    assert_eq!(t.server.order(&[SETTINGS, "turn/start"]), [SETTINGS, "turn/start"]);
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "一つめ");
    assert_eq!((t.info().fast, &kept(&t)[0]["fast"]), (Some(true), &json!(true)));
    finish_turn(&t, "turn-1").await;

    // It stays until it is switched back.
    went(&t.sessions.input(THREAD, said("二つめ")).await);
    assert_eq!((t.server.called(SETTINGS).len(), t.info().fast), (1, Some(true)));
    finish_turn(&t, "turn-2").await;
    went(&t.sessions.input(THREAD, fast("三つめ", false)).await);
    assert_eq!(
        t.server.called(SETTINGS)[1],
        json!({ "threadId": THREAD, "serviceTier": null })
    );
    assert_eq!((t.info().fast, kept(&t)[0].get("fast")), (None, None));

    // What Codex says of it, switched elsewhere, shows too.
    for (tier, shown) in [("priority", Some(true)), ("default", None)] {
        t.server.notify(
            "thread/settings/updated",
            json!({ "threadSettings": { "serviceTier": tier } }),
        );
        until("the tier", 5000, || t.info().fast == shown).await;
    }
}

#[tokio::test]
async fn fast_asked_for_on_a_model_without_it_is_left_and_the_text_goes() {
    let t = on_a_fast_model().await;
    let r = t
        .sessions
        .input(
            THREAD,
            CodexInput {
                model: Some("gpt-b".into()),
                ..fast("一つめ", true)
            },
        )
        .await;
    went_without(&r, SwitchField::Fast, "GPT-B");
    finish_turn(&t, "turn-1").await;
    // The thread runs on it now.
    let r = t.sessions.input(THREAD, fast("二つめ", true)).await;
    went_without(&r, SwitchField::Fast, "GPT-B");
    assert!(t.server.called(SETTINGS).is_empty());
    assert_eq!(t.server.called("turn/start").len(), 2);
    assert_eq!(t.info().fast, None);
}

#[tokio::test]
async fn an_input_switches_the_thread_to_plan_and_back_and_what_codex_leaves_by_itself_shows() {
    let t = on_a_fast_model().await;
    let mode = |mode: &str, model: &str| {
        json!({ "threadId": THREAD, "collaborationMode": { "mode": mode,
            "settings": { "model": model, "reasoning_effort": "high", "developer_instructions": null } } })
    };
    went(&t.sessions.input(THREAD, plan("計画して", true)).await);
    assert_eq!(t.server.called(SETTINGS), [mode("plan", "gpt-a")]);
    assert_eq!(t.server.order(&[SETTINGS, "turn/start"]), [SETTINGS, "turn/start"]);
    assert_eq!((t.info().plan, &kept(&t)[0]["plan"]), (Some(true), &json!(true)));
    finish_turn(&t, "turn-1").await;
    went(&t.sessions.input(THREAD, said("続けて")).await);
    assert_eq!((t.server.called(SETTINGS).len(), t.info().plan), (1, Some(true)));
    finish_turn(&t, "turn-2").await;

    let to_b = CodexInput {
        model: Some("gpt-b".into()),
        ..plan("進めて", false)
    };
    went(&t.sessions.input(THREAD, to_b).await);
    assert_eq!(t.server.called(SETTINGS)[1], mode("default", "gpt-b"));
    assert_eq!((t.info().plan, kept(&t)[0].get("plan")), (None, None));

    // Codex goes into it, and leaves it, by itself.
    for (mode, shown) in [("plan", Some(true)), ("default", None)] {
        t.server.notify(
            "thread/settings/updated",
            json!({ "threadSettings": { "collaborationMode": { "mode": mode } } }),
        );
        until("the mode", 5000, || t.info().plan == shown).await;
    }
}

#[tokio::test]
async fn what_codex_does_not_switch_is_left_with_why_and_the_text_goes() {
    let t = on_a_fast_model().await;
    t.server.handle(SETTINGS, |p, _| {
        if p.get("collaborationMode").is_some() {
            Err("requires experimentalApi".into())
        } else {
            Ok(json!({}))
        }
    });
    let both = CodexInput {
        fast: Some(true),
        ..plan("計画して", true)
    };
    let r = t.sessions.input(THREAD, both).await;
    went_without(&r, SwitchField::Plan, "requires experimentalApi");
    assert_eq!((t.info().fast, t.info().plan), (Some(true), None));
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "計画して");
    assert!(kept(&t)[0].get("inputs").is_none());
}

#[tokio::test]
async fn fast_and_plan_show_again_after_gasho_daemon_and_the_thread_come_back() {
    let t = on_a_fast_model().await;
    let both = CodexInput {
        fast: Some(true),
        ..plan("計画して", true)
    };
    went(&t.sessions.input(THREAD, both).await);
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = t.make();
    again.load().await;
    let shown = |s: &CodexSessions| (Setup::info_of(s).fast, Setup::info_of(s).plan);
    assert_eq!(shown(&again), (Some(true), Some(true)));
    // What Codex says of the thread once it is loaded again goes before what was kept.
    t.server.handle("thread/resume", |p, _| {
        Ok(
            json!({ "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" } }, "model": "gpt-a",
            "serviceTier": "priority", "collaborationMode": { "mode": "default" } }),
        )
    });
    again.wake(THREAD);
    until("loaded again", 5000, || Setup::info_of(&again).hibernation.is_none()).await;
    assert_eq!(shown(&again), (Some(true), None));
}

#[tokio::test]
async fn a_text_sent_as_a_goal_becomes_the_threads_goal_and_the_next_one_is_a_message() {
    let t = Setup::new();
    t.launch().await;
    went(&t.sessions.input(THREAD, goal("試験が通るまで直す")).await);
    assert_eq!(text_of_input(&t.server.called("turn/start")[0]), "試験が通るまで直す");
    assert_eq!(
        t.server.called("thread/goal/set"),
        [json!({ "threadId": THREAD, "objective": "試験が通るまで直す", "status": "active" })]
    );
    assert_eq!(
        t.server.order(&["turn/start", "thread/goal/set"]),
        ["turn/start", "thread/goal/set"]
    );
    finish_turn(&t, "turn-1").await;
    went(&t.sessions.input(THREAD, said("ありがとう")).await);
    assert_eq!(t.server.called("turn/start").len(), 2);
    assert_eq!(t.server.called("thread/goal/set").len(), 1);
}

#[tokio::test]
async fn a_goal_is_set_when_its_turn_ended_first_and_one_codex_refuses_leaves_the_message_sent_once() {
    let t = Setup::new();
    t.launch().await;
    // The turn ends before turn/start is answered.
    t.server.handle("turn/start", |_, s| {
        let id = format!("turn-{}", s.called("turn/start").len());
        s.notify("turn/completed", json!({ "turn": { "id": id, "status": "completed" } }));
        s.notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        Ok(json!({ "turn": { "id": id, "status": "completed" } }))
    });
    went(&t.sessions.input(THREAD, goal("一つめ")).await);
    assert_eq!(t.server.called("thread/goal/set").len(), 1);

    t.server
        .handle("thread/goal/set", |_, _| Err("goals are disabled".into()));
    let r = t.sessions.input(THREAD, goal("二つめ")).await;
    went_without(&r, SwitchField::Goal, "goals are disabled");
    assert_eq!(r.queued, Some(false));
    assert_eq!(t.server.called("turn/start").len(), 2);
    assert!(kept(&t)[0].get("inputs").is_none());
}

/// The sessions of `t` with a key for the tools that gasho-daemon answers.
fn keyed(t: &Setup) -> Arc<CodexSessions> {
    let mut o = t.options();
    o.screen_keys = Some(Arc::new(crate::session_args::tests::OneKey::default()));
    CodexSessions::new(o)
}

/// What the thread was told as the developer's.
fn rules_told(t: &Setup) -> Vec<String> {
    let all = t.server.called("thread/inject_items");
    all.iter()
        .map(|c| c["items"][0]["content"][0]["text"].as_str().unwrap().to_string())
        .collect()
}

/// The words of the tools the thread was loaded with, each time it was loaded again.
fn loaded_with(t: &Setup) -> Vec<Value> {
    let all = t.server.called("thread/resume");
    all.iter()
        .map(|c| c["config"]["mcp_servers.gasho"]["args"][2].clone())
        .collect()
}

const SWITCHING: [&str; 5] = [
    "thread/start",
    "thread/unsubscribe",
    "thread/resume",
    "thread/inject_items",
    "turn/start",
];

#[tokio::test]
async fn a_thread_started_without_the_orchestration_tools_has_them_and_the_rule_before_the_message_that_asks() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    finish_turn(&t, "turn-1").await;
    assert_eq!((t.sessions.orchestration(THREAD), t.info().orchestration), (None, None));

    went(&t.sessions.input(THREAD, orchestration("任せて", true)).await);
    // The same thread, loaded again with them: Codex takes a thread's MCP servers only then.
    assert_eq!(
        t.server.order(&SWITCHING)[2..],
        [
            "thread/unsubscribe",
            "thread/resume",
            "thread/inject_items",
            "turn/start"
        ]
    );
    assert_eq!(t.server.called("thread/resume")[0]["threadId"], THREAD);
    assert_eq!(loaded_with(&t), ["orchestration"]);
    assert!(rules_told(&t).len() == 1 && rules_told(&t)[0].ends_with(crate::orchestration::RULE_TEXT));
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "任せて");
    assert_eq!(
        (t.sessions.orchestration(THREAD), t.info().orchestration),
        (Some(true), Some(true))
    );
    finish_turn(&t, "turn-2").await;
    // Told once.
    went(&t.sessions.input(THREAD, orchestration("続けて", true)).await);
    assert_eq!((rules_told(&t).len(), t.server.called("thread/resume").len()), (1, 1));
}

// 4rtofl/Gasho.Daemon#430, 10
#[tokio::test]
async fn a_thread_given_the_orchestration_tools_since_keeps_its_browser_tools() {
    let t = Setup::new();
    let options = StartOptions {
        browser: true,
        ..StartOptions::default()
    };
    t.sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    finish_turn(&t, "turn-1").await;
    went(&t.sessions.input(THREAD, orchestration("任せて", true)).await);
    assert_eq!(loaded_with(&t), ["browser,orchestration"]);
    assert!(t.sessions.has_browser(THREAD));
}

#[tokio::test]
async fn a_thread_nothing_was_said_in_is_told_the_rule_first_for_codex_to_have_one_to_load_again() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, orchestration("任せて", true)).await);
    assert_eq!(
        t.server.order(&SWITCHING),
        [
            "thread/start",
            "thread/inject_items",
            "thread/unsubscribe",
            "thread/resume",
            "turn/start"
        ]
    );
    assert_eq!(rules_told(&t).len(), 1);
    assert_eq!(t.sessions.orchestration(THREAD), Some(true));
}

#[tokio::test]
async fn orchestration_switched_off_and_on_again_stays_so_over_hibernation_a_restart_and_a_fork() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    t.sessions
        .launch("/work", None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(t.info().orchestration, Some(true));
    // It has them, and the rule, since its start: nothing to do.
    went(&t.sessions.input(THREAD, orchestration("一つめ", true)).await);
    finish_turn(&t, "turn-1").await;
    went(&t.sessions.input(THREAD, orchestration("二つめ", false)).await);
    finish_turn(&t, "turn-2").await;
    let off = |s: &CodexSessions| s.orchestration(THREAD) == Some(false) && Setup::info_of(s).orchestration.is_none();
    assert!(off(&t.sessions));
    assert!(rules_told(&t).is_empty() && t.server.called("thread/resume").is_empty());

    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    let again = keyed(&t);
    again.load().await;
    assert!(off(&again));
    went(&again.input(THREAD, said("続き")).await);
    until("the message", 5000, || t.server.called("turn/start").len() == 3).await;
    assert!(off(&again));
    // It still has the tools, which refuse: only a call tells the model so.
    assert_eq!(loaded_with(&t), ["orchestration"]);
    assert_eq!(again.fork(THREAD, "コピー", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(again.orchestration("fork-1"), Some(false));

    finish_turn(&t, "turn-3").await;
    until("idle", 5000, || {
        let all = again.sessions();
        all.iter()
            .any(|s| s.session_id == THREAD && s.status == SessionStatus::Idle)
    })
    .await;
    went(&again.input(THREAD, orchestration("また任せて", true)).await);
    assert_eq!(again.orchestration(THREAD), Some(true));
    // It has the rule already: only that they answer again is told.
    let told = rules_told(&t);
    assert!(
        told.len() == 1 && !told[0].contains(crate::orchestration::RULE_TEXT),
        "{told:?}"
    );
    assert_eq!(t.server.called("thread/resume").len(), 1);
}

#[tokio::test]
async fn a_hibernated_thread_is_loaded_again_with_the_orchestration_tools_an_input_asks_for() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    let r = t.sessions.input(THREAD, orchestration("任せて", true)).await;
    assert!(r.ok && r.queued == Some(true), "{r:?}");
    until("the message", 5000, || t.server.called("turn/start").len() == 2).await;
    // First as it was, as any input wakes it: what then keeps the tools from it is told as for one that was not asleep.
    assert_eq!(loaded_with(&t), [Value::Null, json!("orchestration")]);
    assert_eq!(rules_told(&t).len(), 1);
    assert_eq!(
        t.server.order(&SWITCHING)[4..],
        [
            "thread/unsubscribe",
            "thread/resume",
            "thread/inject_items",
            "turn/start"
        ]
    );
    assert_eq!(t.sessions.orchestration(THREAD), Some(true));
}

#[tokio::test]
async fn a_thread_that_cannot_be_loaded_again_with_the_orchestration_tools_goes_on_without_them() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    finish_turn(&t, "turn-1").await;
    t.server.handle("thread/resume", |p, _| {
        if p.pointer("/config/mcp_servers.gasho").is_some() {
            return Err("cannot start the server".into());
        }
        Ok(json!({ "thread": { "id": p["threadId"], "cwd": "/work", "status": { "type": "idle" } }, "model": "gpt-test" }))
    });
    let r = t.sessions.input(THREAD, orchestration("任せて", true)).await;
    went_without(&r, SwitchField::Orchestration, "cannot start the server");
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "任せて");
    assert_eq!(
        (
            t.sessions.orchestration(THREAD),
            t.info().orchestration,
            rules_told(&t).len()
        ),
        (None, None, 0)
    );
    finish_turn(&t, "turn-2").await;

    // Not even without them: the message waits, and the session says why.
    t.server.handle("thread/resume", |_, _| Err("no rollout found".into()));
    let r = t.sessions.input(THREAD, orchestration("もう一度", true)).await;
    went_without(&r, SwitchField::Orchestration, "no rollout found");
    assert_eq!(r.queued, Some(true));
    let s = t.info();
    assert_eq!(s.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert!(s.resume_error.is_some_and(|e| e.contains("no rollout found")));
    assert_eq!(kept(&t)[0]["inputs"][0]["text"], "もう一度");
    assert_eq!(t.server.called("turn/start").len(), 2);
}

// Loading a thread again ends what runs in its background (seen of 0.180.0).
#[tokio::test]
async fn a_thread_with_work_in_the_background_is_not_loaded_again_for_the_orchestration_tools() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    t.server.notify(
        "item/started",
        json!({ "turnId": "turn-1", "item": { "type": "commandExecution", "id": "c1", "command": "npm run dev", "status": "inProgress" } }),
    );
    finish_turn(&t, "turn-1").await;
    until("the work", 5000, || t.info().background.is_some_and(|b| b.len() == 1)).await;
    let r = t.sessions.input(THREAD, orchestration("任せて", true)).await;
    went_without(&r, SwitchField::Orchestration, "バックグラウンド");
    assert!(t.server.called("thread/unsubscribe").is_empty());
    assert_eq!(t.server.called("turn/start").len(), 2);
}

// The screen asks for them with each input until the session says it has them.
#[tokio::test]
async fn inputs_that_waited_are_given_the_orchestration_tools_once_and_do_not_undo_switching_them_off() {
    for off in [false, true] {
        let mut t = Setup::new();
        t.sessions = keyed(&t);
        t.launch().await;
        went(&t.sessions.input(THREAD, said("一つめ")).await);
        for text in ["任せて", "続けて"] {
            let r = t.sessions.input(THREAD, orchestration(text, true)).await;
            assert!(r.ok && r.queued == Some(true) && r.unapplied.is_none(), "{r:?}");
        }
        let idle = || {
            t.server
                .notify("thread/status/changed", json!({ "status": { "type": "idle" } }));
        };
        idle();
        until("one left", 5000, || t.info().pending_inputs.map(|p| p.0) == Some(1)).await;
        if off {
            went(&t.sessions.input(THREAD, orchestration("やめて", false)).await);
        }
        idle();
        until("the second", 5000, || t.server.called("turn/start").len() == 3).await;
        let turns = t.server.called("turn/start");
        assert_eq!(
            [text_of_input(&turns[1]), text_of_input(&turns[2])],
            ["任せて", "続けて"]
        );
        assert_eq!(t.server.called("thread/unsubscribe").len(), 1);
        assert_eq!((loaded_with(&t).len(), rules_told(&t).len()), (1, 1));
        assert_eq!(t.sessions.orchestration(THREAD), Some(!off));
    }
}

#[tokio::test]
async fn an_input_that_waited_is_not_said_to_go_without_the_orchestration_tools_the_thread_has() {
    let mut t = Setup::new();
    t.sessions = keyed(&t);
    t.launch().await;
    went(&t.sessions.input(THREAD, orchestration("任せて", true)).await);
    t.server.notify(
        "item/started",
        json!({ "turnId": "turn-1", "item": { "type": "commandExecution", "id": "c1", "command": "npm run dev", "status": "inProgress" } }),
    );
    finish_turn(&t, "turn-1").await;
    until("the work", 5000, || t.info().background.is_some_and(|b| b.len() == 1)).await;
    let serial = {
        let mut inner = t.sessions.lock();
        let thread = inner.threads.get_mut(THREAD).unwrap();
        thread.queue.push_back(orchestration("続けて", true));
        thread.serial
    };
    let sent = t.sessions.flush(THREAD.into(), serial).await;
    assert!(sent.refused.is_none() && sent.left.is_empty(), "{:?}", sent.left);
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "続けて");
    assert_eq!(t.server.called("thread/unsubscribe").len(), 1);
    assert_eq!(t.sessions.orchestration(THREAD), Some(true));
}

// 4rtofl/Gasho.Daemon#637: what Codex says is for the person; how far it came is for the files of the log.
#[tokio::test]
async fn a_thread_whose_app_server_does_not_start_again_says_why_and_the_files_of_the_log_have_how_it_ended() {
    use crate::util::RunError;
    const WHY: &str = "no seat for Blue Yonder";
    let t = Setup::new();
    t.launch().await;
    t.sessions.input(THREAD, said("最初の発言")).await;
    finish_turn(&t, "turn-1").await;
    t.sessions.hibernate_idle(0).await;
    t.server.drop_clients();
    // As start_codex_server gives it.
    let failed = RunError {
        message: WHY.into(),
        code: Some(7),
        ..RunError::default()
    };
    let (again, _, _) = sessions_starting(&t, Err(failed.logged()));
    again.load().await;
    again.wake(THREAD);
    until("the failed start", 5000, || {
        Setup::info_of(&again).resume_error.is_some()
    })
    .await;
    assert_eq!(
        Setup::info_of(&again).resume_error,
        Some(format!("Codex のスレッドを読み込み直せませんでした：{WHY}"))
    );
    crate::util::assert_logged(
        &format!("could not load the thread {THREAD} {WHY}"),
        &format!("could not load the thread {THREAD} … (exit code 7)"),
    );
    // Nor do the other ways to the person have the marks of the log.
    let (entries, _, _, why) = again.page(THREAD, None, 80).await;
    assert_eq!((entries.len(), why.as_deref()), (0, Some(WHY)));
    let why = again.whole_texts(THREAD, &["m".into()]).await.unwrap_err();
    assert_eq!(why, WHY);
    assert_eq!(again.skills(THREAD).await.error.as_deref(), Some(WHY));
}

// ---- the permissions (session.setPermissions; 4rtofl/Gasho.Epic#1842) ----

/// What the config of the person's gives a thread here: it writes in another folder too and uses the network, and Codex
/// reviews what it asks.
fn own_settings() -> Value {
    json!({
        "sandbox": { "type": "workspaceWrite", "writableRoots": ["/data"], "networkAccess": true,
            "excludeTmpdirEnvVar": false, "excludeSlashTmp": false },
        "approvalPolicy": "on-request",
        "approvalsReviewer": "auto_review",
    })
}

/// A thread with what the person's config gives it, as it has again whenever it is loaded again, and its copies have.
async fn on_own_settings() -> Setup {
    let t = Setup::new();
    for method in ["thread/start", "thread/resume", "thread/fork"] {
        t.server.handle(method, move |_, fake| {
            let id = match method {
                "thread/fork" => format!("fork-{}", fake.called(method).len()),
                _ => THREAD.to_string(),
            };
            let thread = json!({ "id": id, "cwd": "/work", "status": { "type": "idle" }, "name": null });
            let mut answer = own_settings();
            answer["thread"] = thread;
            answer["model"] = json!("gpt-test");
            Ok(answer)
        });
    }
    t.launch().await;
    t
}

/// The same, after a turn.
async fn with_a_turn() -> Setup {
    let t = on_own_settings().await;
    went(&t.sessions.input(THREAD, said("一つめ")).await);
    finish_turn(&t, "turn-1").await;
    t
}

/// The params that give the thread `id` what `permission` is, with what the thread has of its own.
fn given(id: &str, permission: &str) -> Value {
    let own = own_settings();
    let (sandbox, approval, reviewer) = match permission {
        "read-only" => (json!({ "type": "readOnly" }), "on-request", "auto_review"),
        "ask" => (own["sandbox"].clone(), "untrusted", "user"),
        "workspace-write" => (own["sandbox"].clone(), "on-request", "auto_review"),
        "full-access-ask" => (json!({ "type": "dangerFullAccess" }), "on-request", "auto_review"),
        "full-access" => (json!({ "type": "dangerFullAccess" }), "never", "auto_review"),
        other => panic!("{other}"),
    };
    json!({ "threadId": id, "sandboxPolicy": sandbox, "approvalPolicy": approval, "approvalsReviewer": reviewer })
}

async fn permit(sessions: &Arc<CodexSessions>, id: &str, permission: &str) {
    let r = sessions.set_permissions(id, permission).await;
    assert!(r.ok && r.warning.is_none(), "{permission}: {r:?}");
}

/// Why it is not changed.
async fn not_permitted(t: &Setup, id: &str, permission: &str) -> String {
    let r = t.sessions.set_permissions(id, permission).await;
    assert!(!r.ok, "{permission}: {r:?}");
    r.error.unwrap()
}

fn current(sessions: &CodexSessions) -> Option<String> {
    Setup::info_of(sessions).permissions.unwrap().current
}

/// The file cannot be written while this folder is where it is written first.
async fn in_the_way(t: &Setup) -> PathBuf {
    let dir = PathBuf::from(format!("{}.tmp", t.file.display()));
    // Once what is being written is.
    until("the last write", 5000, || std::fs::create_dir(&dir).is_ok()).await;
    dir
}

// 1
#[tokio::test]
async fn the_permissions_of_a_thread_are_changed_with_its_own_folders_kept_and_its_conversation_goes_on() {
    let t = with_a_turn().await;
    let p = t.info().permissions.unwrap();
    assert_eq!(p.current.as_deref(), Some("workspace-write"));
    let offered: Vec<String> = p.options.unwrap().into_iter().map(|o| o.id).collect();
    for (at, (permission, access)) in [
        ("read-only", Access::Read),
        ("ask", Access::Ask),
        ("workspace-write", Access::Edit),
        ("full-access-ask", Access::Auto),
        ("full-access", Access::Auto),
    ]
    .into_iter()
    .enumerate()
    {
        permit(&t.sessions, THREAD, permission).await;
        assert_eq!(t.server.called(SETTINGS)[at], given(THREAD, permission));
        assert_eq!(current(&t.sessions).as_deref(), Some(permission));
        assert_eq!(t.sessions.access(THREAD), access, "{permission}");
        assert_eq!(kept(&t)[0]["permission"]["chosen"], permission);
        assert_eq!(offered[at], permission);
    }
    went(&t.sessions.input(THREAD, said("二つめ")).await);
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "二つめ");
    assert_eq!(t.server.called("thread/start").len(), 1);
    assert!(t.server.called("thread/resume").is_empty());
    // Changed in another client of the app-server: that shows.
    let settings = json!({ "sandboxPolicy": { "type": "readOnly" }, "approvalPolicy": "on-request" });
    t.server
        .notify("thread/settings/updated", json!({ "threadSettings": settings }));
    until("the settings", 5000, || {
        current(&t.sessions).as_deref() == Some("read-only")
    })
    .await;
    assert_eq!(t.sessions.access(THREAD), Access::Read);
}

// 4
#[tokio::test]
async fn permissions_gasho_does_not_offer_and_any_of_a_chat_or_a_subtask_are_refused_and_codex_is_asked_nothing() {
    let t = on_own_settings().await;
    for wrong in ["agent", "permission-profile:custom", "Ask", "read-only ", ""] {
        assert_eq!(not_permitted(&t, THREAD, wrong).await, NOT_OFFERED, "{wrong}");
    }
    assert_eq!(not_permitted(&t, "another", "read-only").await, super::NO_SESSION);
    assert!(t.server.called(SETTINGS).is_empty());

    let subtask = StartOptions {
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
    for (chat, options, why) in [(true, StartOptions::default(), OF_CHAT), (false, subtask, OF_SUBTASK)] {
        let t = Setup::new();
        t.server
            .handle("config/read", |_, _| Ok(json!({ "config": {}, "origins": {} })));
        let started = t
            .sessions
            .launch("/work", None, None, None, None, None, chat, &options, None)
            .await;
        assert!(started.is_ok(), "{:?}", started.err());
        assert_eq!(t.info().permissions.unwrap().options, None);
        for permission in ["read-only", "full-access"] {
            assert_eq!(not_permitted(&t, THREAD, permission).await, why);
        }
        assert!(t.server.called(SETTINGS).is_empty());
    }
}

// 2
#[tokio::test]
async fn the_permissions_of_a_hibernated_thread_are_changed_only_once_they_are_written() {
    let t = with_a_turn().await;
    t.sessions.hibernate_idle(0).await;
    permit(&t.sessions, THREAD, "full-access").await;
    assert_eq!(kept(&t)[0]["permission"]["chosen"], "full-access");
    assert_eq!(t.sessions.access(THREAD), Access::Auto);
    let way = in_the_way(&t).await;
    let why = not_permitted(&t, THREAD, "read-only").await;
    assert!(why.contains("保存できなかったため"), "{why}");
    assert_eq!(current(&t.sessions).as_deref(), Some("full-access"));
    assert_eq!(t.sessions.access(THREAD), Access::Auto);
    assert_eq!(kept(&t)[0]["permission"]["chosen"], "full-access");
    std::fs::remove_dir(way).unwrap();
    permit(&t.sessions, THREAD, "read-only").await;
    assert_eq!(t.sessions.access(THREAD), Access::Read);
    // Codex is given it when the thread is loaded again, before what is said.
    assert!(t.server.called(SETTINGS).is_empty());
    assert!(t.sessions.input(THREAD, said("二つめ")).await.ok);
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(t.server.called(SETTINGS), [given(THREAD, "read-only")]);
    assert_eq!(
        t.server.order(&["thread/resume", SETTINGS, "turn/start"]),
        ["turn/start", "thread/resume", SETTINGS, "turn/start"]
    );
    assert_eq!(current(&t.sessions).as_deref(), Some("read-only"));
}

// 2
#[tokio::test]
async fn permissions_a_thread_has_but_that_could_not_be_written_are_said_to_be_so() {
    let t = with_a_turn().await;
    let way = in_the_way(&t).await;
    let r = t.sessions.set_permissions(THREAD, "ask").await;
    assert!(r.ok, "{r:?}");
    assert!(r.warning.unwrap().contains("保存できませんでした"));
    assert_eq!(current(&t.sessions).as_deref(), Some("ask"));
    std::fs::remove_dir(way).unwrap();
}

// 2
#[tokio::test]
async fn the_permissions_chosen_are_given_to_a_thread_again_after_a_restart_with_who_answered_before() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "ask").await;
    let again = started_again(&t, &t.sessions).await;
    until("given again", 5000, || t.server.called(SETTINGS).len() == 2).await;
    assert_eq!(t.server.called(SETTINGS)[1], given(THREAD, "ask"));
    until("has them", 5000, || current(&again).as_deref() == Some("ask")).await;
    assert_eq!(again.access(THREAD), Access::Ask);
    // What the thread had before "ask" is known still.
    permit(&again, THREAD, "workspace-write").await;
    assert_eq!(t.server.called(SETTINGS)[2], given(THREAD, "workspace-write"));
    // It has that by itself: nothing is given to it as it is loaded the next time.
    let last = started_again(&t, &again).await;
    went(&last.input(THREAD, said("二つめ")).await);
    assert_eq!(t.server.called(SETTINGS).len(), 3);
    assert_eq!(current(&last).as_deref(), Some("workspace-write"));
}

// 2
#[tokio::test]
async fn a_thread_that_cannot_be_given_its_permissions_stays_hibernated_until_it_can() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "read-only").await;
    t.sessions.hibernate_idle(0).await;
    t.server.handle(SETTINGS, |_, _| Err("no such policy".into()));
    assert!(t.sessions.input(THREAD, said("二つめ")).await.ok);
    until("the failed load", 5000, || t.info().resume_error.is_some()).await;
    let info = t.info();
    let why = info.resume_error.unwrap();
    assert!(why.contains("選ばれている権限（read-only）"), "{why}");
    assert!(why.contains("no such policy"), "{why}");
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(current(&t.sessions).as_deref(), Some("read-only"));
    // It is left again, and nothing is sent to it.
    assert_eq!(t.server.called("thread/unsubscribe").len(), 2);
    assert_eq!(t.server.called("turn/start").len(), 1);

    t.server.handle(SETTINGS, |_, _| Ok(json!({})));
    t.sessions.wake(THREAD);
    until("the input sent", 5000, || t.server.called("turn/start").len() == 2).await;
    assert_eq!(text_of_input(&t.server.called("turn/start")[1]), "二つめ");
    assert_eq!(current(&t.sessions).as_deref(), Some("read-only"));
    assert_eq!(t.info().resume_error, None);
}

// 2
#[tokio::test]
async fn a_fork_has_the_permissions_chosen_for_the_thread_or_is_not_made() {
    let t = with_a_turn().await;
    // Nothing chosen: the copy has what Codex gives it.
    t.sessions.fork(THREAD, "そのまま", None).await.unwrap();
    assert!(t.server.called(SETTINGS).is_empty());
    permit(&t.sessions, THREAD, "read-only").await;
    assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-2"));
    assert_eq!(t.server.called(SETTINGS)[1], given("fork-2", "read-only"));
    let fork = || t.sessions.sessions().into_iter().find(|s| s.session_id == "fork-2");
    assert_eq!(
        fork().unwrap().permissions.unwrap().current.as_deref(),
        Some("read-only")
    );
    assert_eq!(t.sessions.access("fork-2"), Access::Read);
    let of_it = |all: &Value| {
        let all = all.as_array().unwrap();
        all.iter().find(|s| s["threadId"] == "fork-2").cloned().unwrap()
    };
    assert_eq!(of_it(&kept(&t))["permission"]["chosen"], "read-only");

    t.server.handle(SETTINGS, |_, _| Err("no such policy".into()));
    let why = t.sessions.fork(THREAD, "写し", None).await.unwrap_err();
    assert!(why.contains("フォークしていません"), "{why}");
    let ids: Vec<String> = t.sessions.sessions().into_iter().map(|s| s.session_id).collect();
    assert_eq!(ids, [THREAD, "fork-1", "fork-2"]);
    assert_eq!(t.server.called("thread/unsubscribe"), [json!({ "threadId": "fork-3" })]);
}

// 2
#[tokio::test]
async fn nothing_is_sent_to_a_thread_that_was_to_be_narrowed_before_it_is() {
    let t = with_a_turn().await;
    t.server.handle(SETTINGS, |_, _| Err("no such policy".into()));
    // Widened in vain: it goes on as it was.
    let why = not_permitted(&t, THREAD, "full-access").await;
    assert!(why.contains("no such policy"), "{why}");
    went(&t.sessions.input(THREAD, said("二つめ")).await);
    finish_turn(&t, "turn-2").await;
    assert_eq!(t.server.called("turn/start").len(), 2);

    not_permitted(&t, THREAD, "read-only").await;
    // It shows what it has.
    assert_eq!(current(&t.sessions).as_deref(), Some("workspace-write"));
    let r = t.sessions.input(THREAD, said("三つめ")).await;
    assert!(!r.ok && r.error.as_deref().unwrap().starts_with(NOT_NARROWED), "{r:?}");
    assert_eq!(t.server.called("turn/start").len(), 2);

    t.server.handle(SETTINGS, |_, _| Ok(json!({})));
    went(&t.sessions.input(THREAD, said("四つめ")).await);
    assert_eq!(text_of_input(&t.server.called("turn/start")[2]), "四つめ");
    assert_eq!(t.server.called(SETTINGS).last(), Some(&given(THREAD, "read-only")));
    assert_eq!(current(&t.sessions).as_deref(), Some("read-only"));
}

// 2
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_input_waits_for_the_permissions_of_the_thread_that_are_being_changed() {
    let t = with_a_turn().await;
    // Codex answers only once it may: the input is said meanwhile.
    let answers = Arc::new(AtomicBool::new(false));
    let may = answers.clone();
    t.server.handle(SETTINGS, move |_, _| {
        for _ in 0..1000 {
            if may.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("no such policy".into())
    });
    let sessions = t.sessions.clone();
    let change = tokio::spawn(async move { sessions.set_permissions(THREAD, "read-only").await });
    until("asked", 5000, || t.server.called(SETTINGS).len() == 1).await;
    let sessions = t.sessions.clone();
    let input = tokio::spawn(async move { sessions.input(THREAD, said("二つめ")).await });
    until("said", 5000, || t.info().pending_inputs.is_some()).await;
    pause(50).await;
    answers.store(true, Ordering::SeqCst);
    assert!(!change.await.unwrap().ok);
    // It was not sent with what the thread still had: it waited, and is refused since the thread is not narrowed.
    let r = input.await.unwrap();
    assert!(!r.ok && r.error.as_deref().unwrap().starts_with(NOT_NARROWED), "{r:?}");
    assert_eq!(t.server.called("turn/start").len(), 1);
}

/// Another client of the app-server changes the thread to `settings`.
fn changed_elsewhere(t: &Setup, settings: &Value) {
    t.server
        .notify("thread/settings/updated", json!({ "threadSettings": settings }));
}

// 2
#[tokio::test]
async fn where_another_client_had_a_thread_write_less_it_writes_no_more_once_loaded_again_nor_does_its_fork() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "workspace-write").await;
    let less = json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
        "excludeTmpdirEnvVar": false, "excludeSlashTmp": false });
    let settings = json!({ "sandboxPolicy": less, "approvalPolicy": "on-request", "approvalsReviewer": "auto_review" });
    changed_elsewhere(&t, &settings);
    until("what it has is kept", 5000, || {
        kept(&t)[0]["permission"]["workspaceWritePolicy"] == less
    })
    .await;
    assert_eq!(current(&t.sessions).as_deref(), Some("workspace-write"));
    let given_less = |id: &str| {
        let mut params = given(id, "workspace-write");
        params["sandboxPolicy"] = less.clone();
        params
    };
    // Codex loads it again with what the person's config gives it, which goes further.
    t.sessions.hibernate_idle(0).await;
    t.sessions.wake(THREAD);
    until("given again", 5000, || t.server.called(SETTINGS).len() == 2).await;
    assert_eq!(t.server.called(SETTINGS)[1], given_less(THREAD));
    assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
    assert_eq!(t.server.called(SETTINGS)[2], given_less("fork-1"));
}

// 2
#[tokio::test]
async fn a_fork_has_none_of_the_permissions_that_could_not_be_written() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "read-only").await;
    t.sessions.hibernate_idle(0).await;
    let way = in_the_way(&t).await;
    // Written only once it may be: the thread is forked meanwhile.
    let saving = t.sessions.saving.lock().await;
    let sessions = t.sessions.clone();
    let change = tokio::spawn(async move { sessions.set_permissions(THREAD, "full-access").await });
    let permitting = t.sessions.permitting(THREAD);
    until("being changed", 5000, || permitting.try_lock().is_err()).await;
    let sessions = t.sessions.clone();
    let fork = tokio::spawn(async move { sessions.fork(THREAD, "写し", None).await });
    pause(50).await;
    // No one sees them before they are written.
    assert_eq!(current(&t.sessions).as_deref(), Some("read-only"));
    assert_eq!(t.sessions.access(THREAD), Access::Read);
    assert!(t.server.called("thread/fork").is_empty());
    drop(saving);
    assert!(!change.await.unwrap().ok);
    assert_eq!(fork.await.unwrap().as_deref(), Ok("fork-1"));
    assert_eq!(t.server.called(SETTINGS)[1..], [given("fork-1", "read-only")]);
    for id in [THREAD, "fork-1"] {
        assert_eq!(t.sessions.access(id), Access::Read, "{id}");
    }
    std::fs::remove_dir(way).unwrap();
}

// 2
#[tokio::test]
async fn a_hibernated_thread_goes_as_far_as_its_permissions_show_right_after_a_restart() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "full-access").await;
    t.sessions.hibernate_idle(0).await;
    t.sessions.detach_all().await;
    let again = t.make();
    again.load().await;
    let info = Setup::info_of(&again);
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
    let p = info.permissions.unwrap();
    assert_eq!(
        (p.current.as_deref(), p.access),
        (Some("full-access"), gasho_protocol::PermissionAccess::Auto)
    );
    assert_eq!(again.access(THREAD), Access::Auto);
}

// 2
#[tokio::test]
async fn permissions_refused_to_a_thread_with_what_is_none_of_gashos_are_not_asked_for_again() {
    let t = with_a_turn().await;
    let settings = json!({ "sandboxPolicy": { "type": "readOnly" }, "approvalPolicy": "never" });
    changed_elsewhere(&t, &settings);
    until("the settings", 5000, || current(&t.sessions).is_none()).await;
    t.server.handle(SETTINGS, |_, _| Err("no such policy".into()));
    for permission in ["full-access", "read-only"] {
        let why = not_permitted(&t, THREAD, permission).await;
        assert!(why.contains("no such policy"), "{why}");
    }
    // Codex would take them now: they are not given to it, and the input is sent.
    t.server.handle(SETTINGS, |_, _| Ok(json!({})));
    went(&t.sessions.input(THREAD, said("二つめ")).await);
    assert_eq!(t.server.called("turn/start").len(), 2);
    assert_eq!(t.server.called(SETTINGS).len(), 2);
    assert_eq!(current(&t.sessions), None);
    assert_eq!(kept(&t)[0]["permission"].get("chosen"), None);
}

// 2
#[tokio::test]
async fn what_codex_tells_of_a_thread_as_it_is_loaded_again_is_not_taken_for_what_another_client_chose() {
    let t = with_a_turn().await;
    permit(&t.sessions, THREAD, "full-access").await;
    // Loaded again on a new connection, it is told of first with what the person's config gives it.
    t.server.handle("thread/resume", |_, fake| {
        let own = own_settings();
        let settings = json!({ "sandboxPolicy": own["sandbox"], "approvalPolicy": own["approvalPolicy"],
            "approvalsReviewer": own["approvalsReviewer"] });
        fake.notify("thread/settings/updated", json!({ "threadSettings": settings }));
        let mut answer = own;
        answer["thread"] = json!({ "id": THREAD, "cwd": "/work", "status": { "type": "idle" }, "name": null });
        Ok(answer)
    });
    let again = started_again(&t, &t.sessions).await;
    until("given again", 5000, || t.server.called(SETTINGS).len() == 2).await;
    assert_eq!(t.server.called(SETTINGS)[1], given(THREAD, "full-access"));
    until("has them", 5000, || current(&again).as_deref() == Some("full-access")).await;
    assert_eq!(again.access(THREAD), Access::Auto);
}

// 2
#[tokio::test]
async fn full_access_that_another_client_has_ask_goes_on_asking_once_loaded_again_and_in_a_fork() {
    for approval in [
        json!("on-failure"),
        json!({ "granular": { "rules": true, "sandbox_approval": false } }),
    ] {
        let t = with_a_turn().await;
        permit(&t.sessions, THREAD, "full-access").await;
        let settings = json!({ "sandboxPolicy": { "type": "dangerFullAccess" }, "approvalPolicy": approval,
            "approvalsReviewer": "auto_review" });
        changed_elsewhere(&t, &settings);
        until("the settings", 5000, || current(&t.sessions).is_none()).await;
        t.sessions.hibernate_idle(0).await;
        assert!(t.info().hibernation.is_some());
        t.sessions.wake(THREAD);
        until("loaded again", 5000, || t.info().hibernation.is_none()).await;
        assert_eq!(t.server.called("thread/resume").len(), 1);
        assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
        // Only what was chosen at first.
        assert_eq!(t.server.called(SETTINGS), [given(THREAD, "full-access")], "{approval}");
    }
}

// ---- whether the sandbox starts (4rtofl/Gasho.Epic#1841) ----

const EXEC: &str = "command/exec";
const DENIED: &str = "bwrap: setting up uid map: Permission denied";

/// Sessions whose sandbox is probed, as on Linux, with threads in `sandbox` that have a conversation.
fn probing(sandbox: &str) -> Setup {
    let mut t = Setup::new();
    t.sessions = CodexSessions::new(CodexOptions {
        probe_sandbox: true,
        ..t.options()
    });
    for method in ["thread/start", "thread/resume"] {
        let sandbox = json!({ "type": sandbox });
        t.server.handle(method, move |_, _| {
            let thread = json!({ "id": THREAD, "cwd": "/work", "status": { "type": "idle" }, "preview": "最初の発言" });
            Ok(json!({ "thread": thread, "model": "gpt-test", "sandbox": sandbox, "approvalPolicy": "never" }))
        });
    }
    t
}

/// The command run in the sandbox ends with `code`, having written `stderr`.
fn ends(t: &Setup, code: i32, stderr: &str) {
    let answer = json!({ "exitCode": code, "stdout": "", "stderr": stderr });
    t.server.handle(EXEC, move |_, _| Ok(answer.clone()));
}

fn to_sandbox(t: &Setup, sandbox: &str) {
    t.server.notify(
        "thread/settings/updated",
        json!({ "threadSettings": { "sandboxPolicy": { "type": sandbox }, "approvalPolicy": "never" } }),
    );
}

fn denied() -> Option<SandboxProblem> {
    Some(SandboxProblem {
        kind: SandboxProblemKind::Bwrap,
        detail: Some(DENIED.into()),
    })
}

async fn until_probed(t: &Setup, times: usize) {
    until("the probe", 8000, || t.server.called(EXEC).len() == times).await;
}

async fn until_denied(t: &Setup) {
    until("the problem", 8000, || t.info().sandbox_problem == denied()).await;
}

#[tokio::test]
async fn a_sandbox_that_does_not_start_shows_with_the_session_as_bwraps_problem_or_the_setups() {
    let setup = "error building bubblewrap command: /tmp/codex-1000 must have mode 0700";
    for (sandbox, stderr, kind) in [
        ("readOnly", DENIED, "bwrap"),
        ("workspaceWrite", DENIED, "bwrap"),
        ("readOnly", setup, "setup"),
        ("workspaceWrite", setup, "setup"),
    ] {
        let t = probing(sandbox);
        ends(&t, 1, stderr);
        t.launch().await;
        until("the problem", 5000, || t.info().sandbox_problem.is_some()).await;
        assert_eq!(
            serde_json::to_value(t.info()).unwrap()["sandboxProblem"],
            json!({ "kind": kind, "detail": stderr })
        );
        assert_eq!(
            t.server.called(EXEC),
            [json!({
                "command": ["/bin/true"], "cwd": "/work", "sandboxPolicy": { "type": sandbox },
                "timeoutMs": 5000, "outputBytesCap": 4096,
            })]
        );
        // The session's own sandbox is left as it is, and nothing of the probe is kept.
        assert!(t.server.called("thread/settings/update").is_empty());
        // Written after the problem shows. Its permissions are kept, with the sandbox it has (Permission).
        t.sessions.save().await;
        let saved = kept(&t);
        assert_eq!(saved[0]["permission"]["now"]["sandbox"]["type"], sandbox);
        assert_eq!(saved[0].get("sandboxProblem"), None);
        let text = saved.to_string();
        assert!(!text.contains("sandboxProblem"), "{text}");
        assert!(!text.contains(stderr), "{text}");
    }
}

#[tokio::test]
async fn a_launch_does_not_wait_for_the_probe_of_its_sandbox_whose_problem_is_told_when_it_comes() {
    let mut t = probing("workspaceWrite");
    let changes = Arc::new(AtomicUsize::new(0));
    t.sessions = {
        let changes = changes.clone();
        CodexSessions::new(CodexOptions {
            probe_sandbox: true,
            changed: Arc::new(move || {
                changes.fetch_add(1, Ordering::SeqCst);
            }),
            ..t.options()
        })
    };
    ends(&t, 1, DENIED);
    t.server.hold(EXEC);
    t.launch().await;
    until_probed(&t, 1).await;
    // What the launch itself tells is over.
    until("the models", 5000, || !t.server.called("model/list").is_empty()).await;
    pause(100).await;
    assert_eq!(t.info().sandbox_problem, None);
    let before = changes.load(Ordering::SeqCst);
    t.server.release(EXEC);
    until_denied(&t).await;
    until("the change", 5000, || changes.load(Ordering::SeqCst) > before).await;
}

#[tokio::test]
async fn a_sandbox_that_starts_or_of_which_nothing_is_told_shows_no_problem() {
    for (code, stderr) in [
        (0, ""),
        (0, DENIED),
        (1, "execvp /bin/true: No such file or directory"),
        (1, "something else"),
        (1, ""),
    ] {
        let t = probing("workspaceWrite");
        ends(&t, code, stderr);
        t.launch().await;
        until_probed(&t, 1).await;
        pause(50).await;
        assert_eq!(t.info().sandbox_problem, None, "{code} {stderr}");
    }
    // An app-server without command/exec, and an answer that does not say how the command ended.
    let refused: fn() -> Result<Value, String> = || Err(DENIED.into());
    let untold: fn() -> Result<Value, String> = || Ok(json!({ "stderr": DENIED }));
    for answer in [refused, untold] {
        let t = probing("workspaceWrite");
        t.server.handle(EXEC, move |_, _| answer());
        t.launch().await;
        until_probed(&t, 1).await;
        pause(50).await;
        assert_eq!(t.info().sandbox_problem, None);
    }
}

#[tokio::test]
async fn a_probe_that_takes_too_long_shows_no_problem_even_once_it_is_answered() {
    let mut t = probing("workspaceWrite");
    t.sessions = CodexSessions::new(CodexOptions {
        probe_sandbox: true,
        sandbox_probe_timeout: Duration::from_millis(50),
        ..t.options()
    });
    ends(&t, 1, DENIED);
    t.server.hold(EXEC);
    t.launch().await;
    until_probed(&t, 1).await;
    pause(200).await;
    assert_eq!(t.info().sandbox_problem, None);
    t.server.release(EXEC);
    pause(50).await;
    assert_eq!(t.info().sandbox_problem, None);
}

#[tokio::test]
async fn a_thread_without_codexs_sandbox_and_a_chat_are_not_probed() {
    for sandbox in ["dangerFullAccess", "externalSandbox", "somethingNew"] {
        let t = probing(sandbox);
        ends(&t, 1, DENIED);
        t.launch().await;
        pause(50).await;
        assert!(t.server.called(EXEC).is_empty(), "{sandbox}");
        assert_eq!(t.info().sandbox_problem, None, "{sandbox}");
    }
    let t = probing("readOnly");
    ends(&t, 1, DENIED);
    let options = StartOptions::default();
    let chat = t
        .sessions
        .launch("/work", None, None, None, None, None, true, &options, None)
        .await;
    assert!(chat.is_ok());
    to_sandbox(&t, "workspaceWrite");
    until("the settings", 5000, || t.sessions.access(THREAD) == Access::Edit).await;
    pause(50).await;
    assert!(t.server.called(EXEC).is_empty());
    assert_eq!(t.info().sandbox_problem, None);
    // Nor is any where it is not Linux.
    let mut t = probing("workspaceWrite");
    t.sessions = t.make();
    t.launch().await;
    pause(50).await;
    assert!(t.server.called(EXEC).is_empty());
}

#[tokio::test]
async fn a_thread_that_goes_without_its_sandbox_shows_no_problem_whatever_an_older_probe_tells() {
    let t = probing("workspaceWrite");
    ends(&t, 1, DENIED);
    // While it is probed.
    t.server.hold(EXEC);
    t.launch().await;
    until_probed(&t, 1).await;
    to_sandbox(&t, "dangerFullAccess");
    until("the settings", 5000, || t.sessions.access(THREAD) == Access::Auto).await;
    t.server.release(EXEC);
    pause(100).await;
    assert_eq!(t.info().sandbox_problem, None);
    assert_eq!(t.server.called(EXEC).len(), 1);
    // And once its problem shows.
    to_sandbox(&t, "readOnly");
    until_denied(&t).await;
    assert_eq!(t.server.called(EXEC)[1]["sandboxPolicy"], json!({ "type": "readOnly" }));
    to_sandbox(&t, "dangerFullAccess");
    until("no problem", 5000, || t.info().sandbox_problem.is_none()).await;
    pause(50).await;
    assert_eq!(t.server.called(EXEC).len(), 2);
    assert_eq!(t.info().sandbox_problem, None);
}

#[tokio::test]
async fn of_two_probes_of_a_thread_only_the_newer_tells_and_the_same_settings_start_none() {
    let t = probing("workspaceWrite");
    // Only the first one fails.
    t.server.handle(EXEC, |p, _| {
        let fails = p["sandboxPolicy"]["type"] == "workspaceWrite";
        Ok(json!({ "exitCode": i32::from(fails), "stdout": "", "stderr": if fails { DENIED } else { "" } }))
    });
    t.server.hold(EXEC);
    t.launch().await;
    until_probed(&t, 1).await;
    to_sandbox(&t, "readOnly");
    until_probed(&t, 2).await;
    // The first one's answer comes last.
    t.server.release(EXEC);
    pause(100).await;
    assert_eq!(t.info().sandbox_problem, None);
    to_sandbox(&t, "readOnly");
    pause(50).await;
    assert_eq!(t.server.called(EXEC).len(), 2);
}

#[tokio::test]
async fn a_thread_loaded_again_is_probed_again_and_its_problem_goes_once_the_sandbox_starts() {
    let t = probing("workspaceWrite");
    ends(&t, 1, DENIED);
    t.launch().await;
    until_denied(&t).await;
    ends(&t, 0, "");
    t.server.drop_clients();
    until_probed(&t, 2).await;
    until("no problem", 5000, || t.info().sandbox_problem.is_none()).await;
    assert_eq!(t.info().status, SessionStatus::Idle);
    // It shows again where the sandbox stops starting, and not once its app-server is left.
    ends(&t, 1, DENIED);
    t.server.drop_clients();
    until_denied(&t).await;
    t.sessions.stop_account(HOME).await;
    assert_eq!(t.info().sandbox_problem, None);
}

#[tokio::test]
async fn a_hibernated_thread_shows_no_problem_and_is_probed_again_once_it_is_awake() {
    let t = probing("workspaceWrite");
    ends(&t, 1, DENIED);
    t.server.hold(EXEC);
    t.launch().await;
    until_probed(&t, 1).await;
    t.sessions.hibernate_idle(0).await;
    assert_eq!(t.info().hibernation, Some(SessionInfoHibernation::Hibernated));
    t.server.release(EXEC);
    pause(100).await;
    assert_eq!(t.info().sandbox_problem, None);
    t.sessions.wake(THREAD);
    until_denied(&t).await;
    assert_eq!(t.server.called(EXEC).len(), 2);
    t.sessions.hibernate_idle(0).await;
    assert_eq!(t.info().sandbox_problem, None);
}

#[tokio::test]
async fn a_problem_from_before_the_connection_ended_goes_even_when_the_probe_after_it_tells_nothing() {
    for again in ["no answer", "an error", "something else"] {
        let mut t = probing("workspaceWrite");
        t.sessions = CodexSessions::new(CodexOptions {
            probe_sandbox: true,
            sandbox_probe_timeout: Duration::from_secs(1),
            ..t.options()
        });
        ends(&t, 1, DENIED);
        t.launch().await;
        until_denied(&t).await;
        match again {
            "no answer" => t.server.hold(EXEC),
            "an error" => t.server.handle(EXEC, |_, _| Err("not now".into())),
            _ => ends(&t, 1, "something else"),
        }
        t.server.drop_clients();
        until("the end of the connection", 5000, || t.info().sandbox_problem.is_none()).await;
        // Loaded again in the same sandbox.
        until_probed(&t, 2).await;
        pause(if again == "no answer" { 1200 } else { 100 }).await;
        assert_eq!(t.info().status, SessionStatus::Idle, "{again}");
        assert_eq!(t.info().sandbox_problem, None, "{again}");
    }
}

// ---- the sandbox of a thread whose permissions are changed (4rtofl/Gasho.Epic#1841, 4rtofl/Gasho.Epic#1842) ----

/// The types of the sandboxes probed, in order.
fn probed(t: &Setup) -> Vec<String> {
    let kind = |p: &Value| p["sandboxPolicy"]["type"].as_str().unwrap().to_string();
    t.server.called(EXEC).iter().map(kind).collect()
}

#[tokio::test]
async fn permissions_without_a_sandbox_end_its_problem_and_those_with_another_one_have_it_probed() {
    let t = probing("workspaceWrite");
    ends(&t, 1, DENIED);
    t.launch().await;
    until_denied(&t).await;
    // Codex only answers here: it need not tell of the change for it.
    for permission in ["full-access", "full-access-ask"] {
        permit(&t.sessions, THREAD, permission).await;
        assert_eq!(t.info().sandbox_problem, None, "{permission}");
    }
    permit(&t.sessions, THREAD, "read-only").await;
    until_denied(&t).await;
    assert_eq!(probed(&t), ["workspaceWrite", "readOnly"]);
    // Told of it after all, with a field it was not given: it is the same sandbox.
    let told =
        json!({ "sandboxPolicy": { "type": "readOnly", "networkAccess": false }, "approvalPolicy": "on-request" });
    changed_elsewhere(&t, &told);
    pause(50).await;
    assert_eq!(t.info().sandbox_problem, denied());
    // A change that Codex does not take leaves it in its sandbox.
    t.server.handle(SETTINGS, |_, _| Err("not now".into()));
    not_permitted(&t, THREAD, "full-access").await;
    assert_eq!(t.info().sandbox_problem, denied());
    assert_eq!(probed(&t).len(), 2);
    t.server.handle(SETTINGS, |_, _| Ok(json!({})));
    permit(&t.sessions, THREAD, "ask").await;
    until_probed(&t, 3).await;
    until_denied(&t).await;
    assert_eq!(probed(&t)[2], "workspaceWrite");
    // These differ in what is asked, not in the sandbox.
    permit(&t.sessions, THREAD, "workspace-write").await;
    assert_eq!(t.info().sandbox_problem, denied());
    // What is still being probed as it goes without its sandbox tells nothing any more.
    t.server.hold(EXEC);
    permit(&t.sessions, THREAD, "read-only").await;
    until_probed(&t, 4).await;
    permit(&t.sessions, THREAD, "full-access").await;
    t.server.release(EXEC);
    pause(100).await;
    assert_eq!(t.info().sandbox_problem, None);
    assert_eq!(probed(&t).len(), 4);
}

#[tokio::test]
async fn a_thread_loaded_again_is_probed_once_in_the_sandbox_of_what_the_person_chose() {
    for (permission, sandbox) in [("full-access", None), ("read-only", Some("readOnly"))] {
        let t = probing("workspaceWrite");
        ends(&t, 1, DENIED);
        t.launch().await;
        until_denied(&t).await;
        // Each time it is given what was chosen: a probe of that sandbox, if it is one.
        let all = |times: usize| -> Vec<&str> {
            let given = sandbox.iter().copied().cycle().take(times);
            std::iter::once("workspaceWrite").chain(given).collect()
        };
        permit(&t.sessions, THREAD, permission).await;
        until("the probe", 5000, || probed(&t) == all(1)).await;
        // Codex loads it in the sandbox of the person's config, which it tells of too.
        t.server.handle("thread/resume", |_, fake| {
            let own = json!({ "type": "workspaceWrite" });
            fake.notify(
                "thread/settings/updated",
                json!({ "threadSettings": { "sandboxPolicy": own, "approvalPolicy": "never" } }),
            );
            let thread = json!({ "id": THREAD, "cwd": "/work", "status": { "type": "idle" }, "preview": "最初の発言" });
            Ok(json!({ "thread": thread, "model": "gpt-test", "sandbox": own, "approvalPolicy": "never" }))
        });
        for (times, left) in [(2, "hibernated"), (3, "disconnected")] {
            if left == "hibernated" {
                t.sessions.hibernate_idle(0).await;
                assert_eq!(t.info().sandbox_problem, None);
                t.sessions.wake(THREAD);
            } else {
                t.server.drop_clients();
            }
            until("given again", 8000, || t.server.called(SETTINGS).len() == times).await;
            until("loaded again", 5000, || t.info().hibernation.is_none()).await;
            until("the probe", 5000, || probed(&t) == all(times)).await;
            let problem = sandbox.and_then(|_| denied());
            until("its problem", 5000, || t.info().sandbox_problem == problem).await;
            pause(50).await;
            assert_eq!(probed(&t), all(times), "{permission} {left}");
            assert_eq!(t.info().sandbox_problem, problem, "{permission} {left}");
        }
    }
}

#[tokio::test]
async fn a_fork_is_probed_in_the_sandbox_of_what_was_chosen_for_the_thread_it_copies() {
    for (permission, sandbox) in [("full-access", None), ("read-only", Some("readOnly"))] {
        let t = probing("workspaceWrite");
        ends(&t, 1, DENIED);
        t.server.handle("thread/fork", |_, _| {
            let thread = json!({ "id": "fork-1", "cwd": "/work", "status": { "type": "idle" }, "name": null });
            let own = json!({ "type": "workspaceWrite" });
            Ok(json!({ "thread": thread, "model": "gpt-test", "sandbox": own, "approvalPolicy": "never" }))
        });
        t.launch().await;
        until_denied(&t).await;
        permit(&t.sessions, THREAD, permission).await;
        let before = 1 + usize::from(sandbox.is_some());
        until_probed(&t, before).await;
        assert_eq!(t.sessions.fork(THREAD, "写し", None).await.as_deref(), Ok("fork-1"));
        let problem = sandbox.and_then(|_| denied());
        let of_the_fork = || info_of_id(&t.sessions, "fork-1").sandbox_problem;
        until("the fork's problem", 5000, || of_the_fork() == problem).await;
        pause(50).await;
        assert_eq!(of_the_fork(), problem, "{permission}");
        let asked: Vec<&str> = sandbox.into_iter().collect();
        assert_eq!(probed(&t).split_off(before), asked, "{permission}");
    }
}
