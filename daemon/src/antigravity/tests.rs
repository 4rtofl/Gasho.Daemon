// Antigravity's sessions, against the stand-in for `agy acp` (acp_rpc/tests.rs): never the real agy.
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    EffortLevel, HookEvent, Int, PermissionDecision, QuestionAnswer, SessionInfo, SessionInfoHibernation,
    SessionStatus, TranscriptBlock, TranscriptEntry, TranscriptEntryRole,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{
    AgyImage, AgyInput, AgyOptions, AgySessions, Ask, LOGIN, NOT_WORKING, Opening, Session, agy_version_of, level_for,
    ms_of_iso, question_of, reply_of,
};
use crate::acp_rpc::tests::{FakeAgy, until};
use crate::codex_sessions::Folder;

struct Setup {
    _dir: tempfile::TempDir,
    agy: FakeAgy,
    sessions: Arc<AgySessions>,
    events: Arc<Mutex<Vec<HookEvent>>>,
    appended: Arc<Mutex<Vec<TranscriptEntry>>>,
    logged_out: Arc<AtomicUsize>,
    file: PathBuf,
    cwd: String,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir(&cwd).unwrap();
        let mut s = Setup {
            cwd: cwd.to_string_lossy().into_owned(),
            file: dir.path().join("antigravity-sessions.json"),
            _dir: dir,
            agy: FakeAgy::new(),
            sessions: AgySessions::new(blank()),
            events: Arc::default(),
            appended: Arc::default(),
            logged_out: Arc::default(),
        };
        s.sessions = s.make();
        s
    }

    /// The sessions as gasho-daemon makes them when it starts (again).
    fn make(&self) -> Arc<AgySessions> {
        let agy = self.agy.clone();
        let (events, appended, logged_out) = (self.events.clone(), self.appended.clone(), self.logged_out.clone());
        AgySessions::new(AgyOptions {
            file: self.file.clone(),
            version: "1.23.0".into(),
            instructions: "worktree のルール".into(),
            start: Arc::new(move |_cwd, handler| Ok(agy.connect(handler))),
            describe: Arc::new(|_| Box::pin(async { Some(Folder::default()) })),
            changed: Arc::new(|| {}),
            event: Arc::new(move |e| events.lock().unwrap().push(e)),
            append: Arc::new(move |_, entries| appended.lock().unwrap().extend(entries)),
            logged_out: Arc::new(move || {
                logged_out.fetch_add(1, Ordering::SeqCst);
            }),
        })
    }

    async fn launch(&self) -> String {
        self.sessions.launch(&self.cwd, None, None, None).await.unwrap()
    }

    fn info(&self, id: &str) -> SessionInfo {
        self.sessions
            .sessions()
            .into_iter()
            .find(|s| s.session_id == id)
            .unwrap()
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().iter().map(|e| e.event.clone()).collect()
    }

    fn texts(&self, id: &str) -> Vec<(TranscriptEntryRole, String)> {
        self.sessions
            .page(id, None, 1000)
            .0
            .into_iter()
            .flat_map(|e| {
                let role = e.role;
                e.blocks.into_iter().filter_map(move |b| match b {
                    TranscriptBlock::Text { text } => Some((role, text)),
                    TranscriptBlock::ToolUse { name, .. } => Some((role, format!("tool_use {name}"))),
                    TranscriptBlock::ToolResult { content, is_error, .. } => {
                        Some((role, format!("tool_result {is_error} {content}")))
                    }
                    TranscriptBlock::Image => Some((role, "image".into())),
                    _ => None,
                })
            })
            .collect()
    }

    async fn idle(&self, id: &str) {
        until(|| self.info(id).status == SessionStatus::Idle).await;
    }

    async fn waiting(&self, id: &str) -> String {
        until(|| self.info(id).permission_requests.is_some()).await;
        self.info(id).permission_requests.unwrap()[0].id.clone()
    }
}

fn blank() -> AgyOptions {
    AgyOptions {
        file: PathBuf::new(),
        version: String::new(),
        instructions: String::new(),
        start: Arc::new(|_, _| Err("none".into())),
        describe: Arc::new(|_| Box::pin(async { None })),
        changed: Arc::new(|| {}),
        event: Arc::new(|_| {}),
        append: Arc::new(|_, _| {}),
        logged_out: Arc::new(|| {}),
    }
}

fn said(text: &str) -> AgyInput {
    AgyInput {
        text: text.into(),
        ..AgyInput::default()
    }
}

use TranscriptEntryRole::{Assistant, System, User};

#[tokio::test]
async fn a_session_starts_as_gasho_with_the_rule_and_its_answer_is_recorded_with_its_title_context_and_commands() {
    let s = Setup::new();
    let id = s.launch().await;
    let init = &s.agy.received("initialize")[0]["params"];
    assert_eq!(init["clientInfo"]["name"], json!("gasho-daemon"));
    assert_eq!(init["clientCapabilities"]["elicitation"], json!({ "form": {} }));
    assert_eq!(init["clientCapabilities"]["auth"], json!({ "terminal": true }));
    assert_eq!(
        s.agy.conversation(&id).unwrap().append.as_deref(),
        Some("worktree のルール")
    );
    let info = s.info(&id);
    assert_eq!(info.agent, Some(gasho_protocol::AgentKind::Antigravity));
    assert_eq!(info.status, SessionStatus::Idle);
    assert_eq!(info.model.as_deref(), Some("Gemini 4 Neon"));
    assert_eq!(info.effort, Some(EffortLevel::High));
    assert_eq!(info.context.as_ref().map(|c| c.size.0), Some(1_048_576));
    let skills = s.sessions.skills(&id).skills.unwrap();
    assert_eq!(
        skills.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
        ["goal", "compact"]
    );

    let r = s.sessions.input(&id, said("こんにちは"), None).await;
    assert!(r.ok && r.queued.is_none());
    s.idle(&id).await;
    until(|| s.events().contains(&"Stop".to_string())).await;
    assert_eq!(
        s.texts(&id),
        [
            (User, "こんにちは".into()),
            (Assistant, "応答：こんにちは（text）".into())
        ]
    );
    let info = s.info(&id);
    // Named after its first message; agy's title is kept beside it.
    assert_eq!(info.name.as_deref(), Some("こんにちは"));
    assert_eq!(info.title.as_deref(), Some("題：こんにちは"));
    assert_eq!(info.context.as_ref().map(|c| c.used.0), Some(9769));
    assert_eq!(s.events(), ["UserPromptSubmit", "Stop"]);
    let stop = s.events.lock().unwrap()[1].clone();
    assert_eq!(stop.summary.as_deref(), Some("応答：こんにちは（text）"));
    assert_eq!(s.appended.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_permission_is_allowed_once_or_denied_once_and_always_is_refused() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("権限を試す"), None).await;
    let p = s.waiting(&id).await;
    let info = s.info(&id);
    assert_eq!(info.status, SessionStatus::Waiting);
    let req = &info.permission_requests.unwrap()[0];
    assert_eq!(req.tool_name, "run_command");
    assert_eq!(req.summary.as_deref(), Some("touch x.txt"));
    assert!(req.always.is_none());
    assert!(req.input.contains("\"CommandLine\": \"touch x.txt\""));
    let notified = s.events.lock().unwrap().last().cloned().unwrap();
    assert_eq!(notified.event, "Notification");
    assert_eq!(notified.notification_type.as_deref(), Some("permission_prompt"));

    assert_eq!(
        s.sessions.answer(&id, &p, PermissionDecision::Always, None).as_deref(),
        Some(super::NO_ALWAYS)
    );
    assert_eq!(s.sessions.answer(&id, &p, PermissionDecision::Allow, None), None);
    s.idle(&id).await;
    let answered = s
        .agy
        .world
        .lock()
        .unwrap()
        .received
        .iter()
        .rev()
        .find(|m| m.get("result").is_some())
        .cloned();
    assert_eq!(
        answered.unwrap(),
        json!({ "jsonrpc": "2.0", "id": "1", "result": { "outcome": { "outcome": "selected", "optionId": "allow" } } })
    );
    assert!(s.texts(&id).contains(&(Assistant, "許可を受けました".into())));
    assert!(
        s.texts(&id)
            .contains(&(User, "tool_result false Command exited with code 0.".into()))
    );

    s.sessions.input(&id, said("もう一度権限を"), None).await;
    let p = s.waiting(&id).await;
    assert_eq!(s.sessions.answer(&id, &p, PermissionDecision::Deny, None), None);
    s.idle(&id).await;
    let texts = s.texts(&id);
    assert!(
        texts
            .last()
            .unwrap()
            .1
            .starts_with("tool_result true permission check failed"),
        "{texts:?}"
    );
    assert_eq!(
        s.sessions.answer(&id, &p, PermissionDecision::Allow, None).as_deref(),
        Some(super::ANSWERED)
    );
}

#[tokio::test]
async fn a_question_comes_as_a_form_and_is_answered_by_the_value_of_the_option_picked() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("質問して"), None).await;
    let p = s.waiting(&id).await;
    let req = s.info(&id).permission_requests.unwrap()[0].clone();
    assert_eq!(req.tool_name, "AskUserQuestion");
    let q = &req.questions.unwrap()[0];
    assert_eq!(q.question, "A と B のどちらで進めますか？");
    assert_eq!(
        q.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        ["A", "B"]
    );
    let answers = [QuestionAnswer {
        picked: vec![Int(1)],
        text: Some("急ぎで".into()),
    }];
    assert_eq!(
        s.sessions.answer(&id, &p, PermissionDecision::Allow, Some(&answers)),
        None
    );
    s.idle(&id).await;
    let texts = s.texts(&id);
    assert_eq!(texts.last().unwrap().1, r#"答え：{"q1":"2","q1_other":"急ぎで"}"#);
    // agy ends ask_question with nothing in its result: the question and the answer are recorded in it.
    assert!(texts.contains(&(
        User,
        "tool_result false 「A と B のどちらで進めますか？」→「B、急ぎで」".into()
    )));
}

#[tokio::test]
async fn a_question_without_the_id_of_its_tool_call_is_recorded_on_the_ask_question_running_and_one_declined_says_so() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("質問して（番号なし）"), None).await;
    let p = s.waiting(&id).await;
    let answers = [QuestionAnswer {
        picked: vec![Int(0)],
        text: None,
    }];
    assert_eq!(
        s.sessions.answer(&id, &p, PermissionDecision::Allow, Some(&answers)),
        None
    );
    s.idle(&id).await;
    assert!(
        s.texts(&id)
            .contains(&(User, "tool_result false 「A と B のどちらで進めますか？」→「A」".into()))
    );

    s.sessions.input(&id, said("また質問して"), None).await;
    let p = s.waiting(&id).await;
    assert_eq!(s.sessions.answer(&id, &p, PermissionDecision::Deny, None), None);
    s.idle(&id).await;
    let results: Vec<_> = s
        .texts(&id)
        .into_iter()
        .filter(|(_, t)| t.starts_with("tool_result"))
        .collect();
    assert_eq!(results.last().unwrap().1, "tool_result false 答えませんでした");
}

#[tokio::test]
async fn an_interrupted_turn_ends_as_cancelled_and_what_agy_asked_is_answered_as_cancelled() {
    let s = Setup::new();
    let id = s.launch().await;
    assert_eq!(s.sessions.interrupt(&id).await.error.as_deref(), Some(NOT_WORKING));
    s.sessions.input(&id, said("長く書いて"), None).await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    until(|| s.agy.received("session/prompt").len() == 1).await;
    assert!(s.sessions.interrupt(&id).await.ok);
    s.idle(&id).await;
    assert_eq!(
        s.agy.received("session/cancel")[0]["params"],
        json!({ "sessionId": id })
    );
    let texts = s.texts(&id);
    assert_eq!(texts.last().unwrap(), &(System, "割り込まれました".into()));
    assert!(s.sessions.page(&id, None, 100).0.last().unwrap().interrupted == Some(true));

    // A permission open when it is interrupted.
    s.sessions.input(&id, said("権限を"), None).await;
    s.waiting(&id).await;
    assert!(s.sessions.interrupt(&id).await.ok);
    s.idle(&id).await;
    assert!(s.info(&id).permission_requests.is_none());
    let answered = s
        .agy
        .world
        .lock()
        .unwrap()
        .received
        .iter()
        .rev()
        .find(|m| m.get("result").is_some())
        .cloned();
    assert_eq!(
        answered.unwrap()["result"],
        json!({ "outcome": { "outcome": "cancelled" } })
    );
}

#[tokio::test]
async fn a_message_sent_while_agy_works_joins_the_turn_which_goes_on_until_its_answer() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("長く書いて"), None).await;
    until(|| s.agy.received("session/prompt").len() == 1).await;
    let r = s.sessions.input(&id, said("ついでにこれも"), None).await;
    assert!(r.ok && r.queued.is_none());
    // The first prompt is answered at once without its usage, and the text goes on: the turn is not over.
    until(|| s.agy.received("session/prompt").len() == 2).await;
    s.idle(&id).await;
    assert_eq!(s.events().iter().filter(|e| *e == "Stop").count(), 1);
    assert_eq!(
        s.texts(&id),
        [
            (User, "長く書いて".into()),
            (Assistant, "書きはじめ。".into()),
            (User, "ついでにこれも".into()),
            (Assistant, "書きおわり。足された発言：ついでにこれも".into()),
        ]
    );
}

#[tokio::test]
async fn renaming_is_kept_by_gasho_and_removing_closes_the_conversation_which_stays_with_agy() {
    let s = Setup::new();
    let id = s.launch().await;
    assert!(s.sessions.rename(&id, "調べもの").await.ok);
    assert_eq!(s.info(&id).name.as_deref(), Some("調べもの"));
    // Not named again after its first message.
    s.sessions.input(&id, said("最初の発言"), None).await;
    s.idle(&id).await;
    assert_eq!(s.info(&id).name.as_deref(), Some("調べもの"));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    assert_eq!(saved[0]["name"], json!("調べもの"));

    assert!(s.sessions.remove(&id).await.ok);
    assert!(!s.sessions.has(&id));
    assert_eq!(s.agy.received("session/close")[0]["params"], json!({ "sessionId": id }));
    assert!(s.agy.received("session/delete").is_empty());
    assert!(s.agy.conversation(&id).is_some());
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    assert_eq!(s.events().last().map(String::as_str), Some("SessionEnd"));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    assert_eq!(saved, json!([]));
}

#[tokio::test]
async fn after_gasho_daemon_restarts_a_session_goes_on_with_session_resume_and_its_thinking_level_is_set_again() {
    let s = Setup::new();
    let id = s
        .sessions
        .launch(&s.cwd, Some("続き"), Some("low"), None)
        .await
        .unwrap();
    assert_eq!(s.info(&id).effort, Some(EffortLevel::Low));
    s.sessions.input(&id, said("覚えて"), None).await;
    s.idle(&id).await;
    until(|| std::fs::read_to_string(&s.file).is_ok_and(|t| t.contains("応答：覚えて"))).await;

    // gasho-daemon starts again: the session is kept, without a process of agy, until it is used.
    let again = s.make();
    again.load().await;
    let info = again.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(info.name.as_deref(), Some("続き"));
    // Its thinking level is the one Gasho chose, before agy is started again.
    assert_eq!(info.effort, Some(EffortLevel::Low));
    assert_eq!(again.page(&id, None, 10).1, 0);
    assert_eq!(again.page(&id, None, 10).2, 2);
    let started = s.agy.world.lock().unwrap().started;

    // agy goes back to its default level ("high") on session/resume; the one Gasho chose is set again.
    let r = again.input(&id, said("続けて"), None).await;
    assert!(r.ok && r.queued == Some(true));
    until(|| again.sessions()[0].status == SessionStatus::Idle && again.sessions()[0].hibernation.is_none()).await;
    until(|| again.page(&id, None, 10).2 == 4).await;
    assert_eq!(s.agy.world.lock().unwrap().started, started + 1);
    assert_eq!(s.agy.received("session/resume").len(), 1);
    assert!(s.agy.received("session/load").is_empty());
    assert_eq!(s.agy.conversation(&id).unwrap().level, "low");
    assert_eq!(again.sessions()[0].effort, Some(EffortLevel::Low));
}

#[tokio::test]
async fn an_idle_session_hibernates_its_agy_ends_and_an_input_brings_it_back_at_its_thinking_level() {
    let s = Setup::new();
    let id = s.sessions.launch(&s.cwd, None, Some("medium"), None).await.unwrap();
    // Something said, so that it goes on with session/resume.
    s.sessions.input(&id, said("最初"), None).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    s.sessions.input(&id, said("起きて"), None).await;
    until(|| s.texts(&id).len() == 4).await;
    assert_eq!(s.agy.received("session/resume").len(), 1);
    assert!(s.info(&id).hibernation.is_none());
    // agy went back to "high" on session/resume: "medium" is set again.
    assert_eq!(s.agy.conversation(&id).unwrap().level, "medium");
    assert_eq!(s.info(&id).effort, Some(EffortLevel::Medium));
}

#[tokio::test]
async fn when_agy_ends_during_a_turn_the_turn_fails_and_the_next_input_starts_it_again() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("長く書いて"), None).await;
    until(|| s.agy.received("session/prompt").len() == 1).await;
    // The process ends (killed, crashed).
    let rpc = s.sessions.lock().sessions.get(&id).unwrap().rpc.clone().unwrap();
    rpc.close();
    until(|| s.events().contains(&"StopFailure".to_string())).await;
    assert_eq!(
        s.texts(&id).last().unwrap(),
        &(System, "Antigravity との接続が切れました。".into())
    );
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    s.sessions.input(&id, said("もう一度"), None).await;
    until(|| s.texts(&id).last().unwrap().1 == "応答：もう一度（text）").await;
}

#[tokio::test]
async fn without_a_login_the_launch_says_how_to_log_in_and_nothing_is_kept() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().logged_in = false;
    let e = s.sessions.launch(&s.cwd, None, None, None).await.unwrap_err();
    assert_eq!(e, LOGIN);
    assert!(e.contains("agy acp --login"));
    assert_eq!(s.logged_out.load(Ordering::SeqCst), 1);
    assert!(s.sessions.sessions().is_empty());
    until(|| s.agy.world.lock().unwrap().running == 0).await;
}

#[tokio::test]
async fn a_closed_conversation_says_so_when_it_is_sent_to() {
    let s = Setup::new();
    let id = s.launch().await;
    s.agy.world.lock().unwrap().closed.insert(id.clone());
    s.sessions.input(&id, said("まだいる？"), None).await;
    until(|| s.events().contains(&"StopFailure".to_string())).await;
    assert!(
        s.texts(&id)
            .last()
            .unwrap()
            .1
            .contains("Antigravity にこの会話がありません")
    );
    assert_eq!(s.info(&id).status, SessionStatus::Idle);
}

#[tokio::test]
async fn files_go_as_images_and_links_and_the_conversation_shows_them_as_paths() {
    let s = Setup::new();
    let id = s.launch().await;
    let input = AgyInput {
        text: "これを見て".into(),
        images: vec![AgyImage {
            mime_type: "image/png".into(),
            path: "/a/shot.png".into(),
            data: "iVBORw0KGgo=".into(),
        }],
        files: vec!["/a/notes.txt".into(), "/a/my notes #2 100%.txt".into()],
    };
    s.sessions.input(&id, input, None).await;
    s.idle(&id).await;
    let prompt = &s.agy.received("session/prompt")[0]["params"]["prompt"];
    assert_eq!(
        *prompt,
        json!([
            { "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" },
            { "type": "resource_link", "uri": "file:///a/notes.txt", "name": "notes.txt" },
            { "type": "resource_link", "uri": "file:///a/my%20notes%20%232%20100%25.txt", "name": "my notes #2 100%.txt" },
            { "type": "text", "text": "これを見て" },
        ])
    );
    assert_eq!(
        s.texts(&id)[..2],
        [
            (
                User,
                "これを見て\n\n@/a/shot.png\n@/a/notes.txt\n@/a/my notes #2 100%.txt".into()
            ),
            (User, "image".into())
        ]
    );
}

#[tokio::test]
async fn switching_the_effort_level_sets_the_nearest_thinking_level_the_model_has() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("上げて"), Some("max")).await;
    s.idle(&id).await;
    assert_eq!(s.agy.conversation(&id).unwrap().level, "xhigh");
    assert_eq!(s.info(&id).effort, Some(EffortLevel::Xhigh));
    let set = s.agy.received("session/set_config_option");
    assert_eq!(set.last().unwrap()["params"]["configId"], json!("thought_level"));
}

#[tokio::test]
async fn past_conversations_are_listed_by_agy_and_one_is_opened_again_with_what_was_said() {
    let s = Setup::new();
    let open = s.launch().await;
    s.agy.keep(
        "11111111-1111-4111-8111-111111111111",
        &s.cwd,
        "前の会話",
        vec![("user", "前の質問"), ("agent", "前の答え")],
    );
    s.agy
        .keep("22222222-2222-4222-8222-222222222222", "/elsewhere", "よそ", vec![]);
    let past = s.sessions.history(&s.cwd, false).await;
    // The open session and another folder's are left out.
    assert_eq!(past.len(), 1);
    assert_eq!(past[0].session_id, "11111111-1111-4111-8111-111111111111");
    assert_eq!(past[0].title.as_deref(), Some("前の会話"));
    assert_eq!(past[0].agent, Some(gasho_protocol::AgentKind::Antigravity));
    assert!(past.iter().all(|p| p.session_id != open));

    s.appended.lock().unwrap().clear();
    let id = s.sessions.reopen("11111111-1111-4111-8111-111111111111").await.unwrap();
    assert_eq!(s.agy.received("session/load").len(), 1);
    assert_eq!(
        s.texts(&id),
        [(User, "前の質問".into()), (Assistant, "前の答え".into())]
    );
    // What agy gives back goes to the browsers once each, as it comes.
    let appended: Vec<_> = s.appended.lock().unwrap().iter().map(|e| e.role).collect();
    assert_eq!(appended, [User, Assistant]);
    assert_eq!(s.info(&id).name.as_deref(), Some("前の会話"));
    assert!(s.sessions.reopen("33333333-3333-4333-8333-333333333333").await.is_err());
}

#[test]
fn levels_versions_and_times_are_read_as_agy_gives_them() {
    let all: Vec<String> = ["low", "medium", "high", "xhigh"].map(String::from).to_vec();
    // Nothing as low: the lowest it has.
    assert_eq!(level_for("low", &all[2..]).as_deref(), Some("high"));
    assert_eq!(level_for("low", &["fast".to_string()]), None);
    let three = &all[..3];
    assert_eq!(level_for("max", &all).as_deref(), Some("xhigh"));
    assert_eq!(level_for("max", three).as_deref(), Some("high"));
    assert_eq!(level_for("xhigh", three).as_deref(), Some("high"));
    assert_eq!(level_for("low", three).as_deref(), Some("low"));
    assert_eq!(level_for("nonsense", three), None);
    assert_eq!(agy_version_of("1.5.25\n").as_deref(), Some("1.5.25"));
    assert_eq!(agy_version_of("Antigravity CLI 1.2.3").as_deref(), Some("1.2.3"));
    assert_eq!(agy_version_of("oops"), None);
    assert_eq!(ms_of_iso("2026-12-08T02:32:55Z"), Some(1_796_697_175_000));
    assert_eq!(ms_of_iso("1970-01-01T00:00:01.5Z"), Some(1500));
    assert_eq!(ms_of_iso("1970-01-01T09:00:00+09:00"), Some(0));
}

/// Holds agy's next answer to `method` until the Notify returned is told.
fn hold(s: &Setup, method: &'static str) -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    s.agy.world.lock().unwrap().hold.insert(method, gate.clone());
    gate
}

async fn hibernated(s: &Setup) -> String {
    let id = s.launch().await;
    s.sessions.input(&id, said("最初"), None).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    id
}

#[tokio::test]
async fn a_listing_given_up_on_still_ends_the_agy_started_for_it() {
    let s = Setup::new();
    let _gate = hold(&s, "session/list");
    let listed = tokio::time::timeout(Duration::from_millis(200), s.sessions.history(&s.cwd, false)).await;
    assert!(listed.is_err());
    until(|| s.agy.world.lock().unwrap().running == 0).await;
}

#[tokio::test]
async fn an_input_sent_while_a_session_comes_back_is_sent_once_it_goes_on_with_its_conversation() {
    let s = Setup::new();
    let id = hibernated(&s).await;
    let gate = hold(&s, "session/resume");
    s.sessions.wake(&id);
    until(|| s.agy.received("session/resume").len() == 1).await;
    let r = s.sessions.input(&id, said("戻る途中"), None).await;
    assert_eq!(r.queued, Some(true));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(s.agy.received("session/prompt").len(), 1);
    gate.notify_one();
    until(|| s.agy.received("session/prompt").len() == 2).await;
    s.idle(&id).await;
    until(|| s.texts(&id).last().is_some_and(|t| t.1.starts_with("応答：戻る途中"))).await;
}

#[tokio::test]
async fn a_session_woken_is_not_hibernated_again_at_once_nor_while_it_comes_back() {
    let s = Setup::new();
    let id = hibernated(&s).await;
    {
        // It was last used long ago.
        let mut inner = s.sessions.lock();
        let session = inner.sessions.get_mut(&id).unwrap();
        session.info.last_activity_at = Some(Int(0));
        session.saved.last_activity_at = 0;
        session.saved.launched_at = 0;
    }
    let gate = hold(&s, "session/resume");
    s.sessions.wake(&id);
    until(|| s.agy.received("session/resume").len() == 1).await;
    s.sessions.hibernate_idle(0).await;
    assert_eq!(s.agy.world.lock().unwrap().running, 1);
    gate.notify_one();
    until(|| s.info(&id).hibernation.is_none()).await;
    s.sessions.hibernate_idle(60_000).await;
    assert!(s.info(&id).hibernation.is_none());
    assert_eq!(s.agy.world.lock().unwrap().running, 1);
}

#[tokio::test]
async fn an_input_taken_from_the_queue_as_agy_ends_goes_back_to_it_and_leaves_the_session_idle() {
    let s = Setup::new();
    let id = s.launch().await;
    let (rpc, serial) = {
        let inner = s.sessions.lock();
        let session = &inner.sessions[&id];
        (session.rpc.clone().unwrap(), session.serial)
    };
    rpc.close();
    until(|| s.info(&id).hibernation.is_some()).await;
    // send_waiting took it, then agy ended before it was sent.
    assert!(!s.sessions.send_prompt(&id, serial, rpc, said("届かない"), 1));
    assert_eq!(s.info(&id).status, SessionStatus::Idle);
    assert_eq!(s.sessions.waiting_inputs(), 1);
    assert!(s.texts(&id).is_empty());
}

#[tokio::test]
async fn a_page_of_a_negative_size_is_empty() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("最初"), None).await;
    s.idle(&id).await;
    let (entries, _, total, error) = s.sessions.page(&id, None, -1);
    assert!(entries.is_empty() && error.is_none());
    assert_eq!(total, 2);
}

#[tokio::test]
async fn an_effort_level_gasho_does_not_know_is_refused_before_agy_starts() {
    let s = Setup::new();
    let e = s.sessions.launch(&s.cwd, None, Some("ultra"), None).await.unwrap_err();
    assert!(e.contains("ultra"), "{e}");
    assert_eq!(s.agy.world.lock().unwrap().started, 0);
}

#[tokio::test]
async fn a_start_that_ends_does_not_take_away_the_mark_of_another_under_way() {
    use futures_util::FutureExt;
    let s = Setup::new();
    let id = hibernated(&s).await;
    let gate = hold(&s, "session/resume");
    let (me, i) = (s.sessions.clone(), id.clone());
    let first = tokio::spawn(async move { me.ensure(&i).await });
    until(|| s.agy.received("session/resume").len() == 1).await;
    // Another start comes to be under way meanwhile (as after one that failed).
    let other: Opening = async {
        std::future::pending::<()>().await;
        Ok(())
    }
    .boxed()
    .shared();
    s.sessions.lock().sessions.get_mut(&id).unwrap().opening = Some(other.clone());
    gate.notify_one();
    first.await.unwrap().unwrap();
    let inner = s.sessions.lock();
    assert!(inner.sessions[&id].opening.as_ref().is_some_and(|o| o.ptr_eq(&other)));
}

#[tokio::test]
async fn an_image_that_cannot_be_read_any_more_is_not_sent_and_the_conversation_says_why() {
    let s = Setup::new();
    let id = s.launch().await;
    let input = AgyInput {
        text: "見て".into(),
        images: vec![AgyImage {
            mime_type: "image/png".into(),
            path: "/nonexistent/shot.png".into(),
            data: String::new(),
        }],
        files: vec![],
    };
    assert!(s.sessions.input(&id, input, None).await.ok);
    until(|| {
        s.texts(&id)
            .iter()
            .any(|(r, t)| *r == System && t.contains("/nonexistent/shot.png"))
    })
    .await;
    assert!(s.agy.received("session/prompt").is_empty());
    assert_eq!(s.sessions.waiting_inputs(), 0);
    assert_eq!(s.info(&id).status, SessionStatus::Idle);
}

#[test]
fn a_permission_without_a_choice_to_reject_once_cannot_be_denied() {
    let ask = Ask::Permission {
        allow: Some("allow".into()),
        deny: None,
    };
    assert!(reply_of(&ask, PermissionDecision::Deny, None).is_err());
}

#[tokio::test]
async fn an_agy_that_ends_right_after_starting_a_conversation_is_kept_as_hibernated() {
    let s = Setup::new();
    let mut o = blank();
    o.file = s.file.clone();
    o.describe = Arc::new(|_| Box::pin(async { Some(Folder::default()) }));
    o.start = Arc::new(|_, handler| {
        let (client, agent) = tokio::io::duplex(1 << 16);
        let (client_read, client_write) = tokio::io::split(client);
        let (agent_read, mut agent_write) = tokio::io::split(agent);
        tokio::spawn(async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut lines = tokio::io::BufReader::new(agent_read).lines();
            for result in [
                json!({ "protocolVersion": 1, "agentCapabilities": {} }),
                json!({ "sessionId": "s-1", "configOptions": [] }),
            ] {
                let Ok(Some(line)) = lines.next_line().await else {
                    return;
                };
                let id = serde_json::from_str::<Value>(&line).unwrap()["id"].clone();
                let answer = json!({ "jsonrpc": "2.0", "id": id, "result": result });
                agent_write.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
            }
            // agy ends at once.
            drop(agent_write);
            drop(lines);
        });
        Ok(crate::acp_rpc::AcpRpc::over(client_read, client_write, handler))
    });
    let sessions = AgySessions::new(o);
    let id = sessions.launch(&s.cwd, None, None, None).await.unwrap();
    let info = sessions.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
}

#[tokio::test]
async fn an_input_that_switches_the_thinking_level_is_sent_after_the_switch_and_before_what_comes_after_it() {
    let s = Setup::new();
    let id = s.launch().await;
    let gate = hold(&s, "session/set_config_option");
    let (me, i) = (s.sessions.clone(), id.clone());
    let first = tokio::spawn(async move { me.input(&i, said("下げて"), Some("low")).await });
    until(|| s.agy.received("session/set_config_option").len() == 1).await;
    s.sessions.input(&id, said("次"), None).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(s.agy.received("session/prompt").is_empty());
    gate.notify_one();
    assert!(first.await.unwrap().ok);
    until(|| s.agy.received("session/prompt").len() == 2).await;
    let prompts = s.agy.received("session/prompt");
    assert_eq!(prompts[0]["params"]["prompt"][0]["text"], json!("下げて"));
    assert_eq!(prompts[1]["params"]["prompt"][0]["text"], json!("次"));
}

#[test]
fn only_one_other_at_the_end_makes_a_free_answer() {
    let params = json!({ "mode": "form", "message": "?", "requestedSchema": { "type": "object", "properties": {
        "a": { "type": "string", "title": "A?", "oneOf": [{ "const": "1", "title": "はい" }] },
        "a_other_other": { "type": "string", "title": "別の問い" },
    } } });
    let (info, _) = question_of(params.as_object().unwrap()).unwrap();
    assert_eq!(info.questions.unwrap().len(), 2);
}

#[tokio::test]
async fn a_session_removed_and_opened_again_while_an_input_switches_its_level_still_sends_what_it_is_given() {
    let s = Setup::new();
    let id = s.launch().await;
    let gate = hold(&s, "session/set_config_option");
    let (me, i) = (s.sessions.clone(), id.clone());
    let first = tokio::spawn(async move { me.input(&i, said("下げて"), Some("low")).await });
    until(|| s.agy.received("session/set_config_option").len() == 1).await;
    {
        // Removed, and opened again under the same id (a past conversation), meanwhile.
        let mut inner = s.sessions.lock();
        let old = inner.sessions.shift_remove(&id).unwrap();
        inner.serial += 1;
        let serial = inner.serial;
        let mut saved = old.saved.clone();
        saved.queue.clear();
        inner.sessions.insert(id.clone(), Session::new(serial, saved));
    }
    gate.notify_one();
    first.await.expect("the input ends without a panic");
    s.sessions.input(&id, said("入れ直した後"), None).await;
    until(|| {
        s.agy
            .received("session/prompt")
            .iter()
            .any(|p| p["params"]["prompt"][0]["text"] == json!("入れ直した後"))
    })
    .await;
}
