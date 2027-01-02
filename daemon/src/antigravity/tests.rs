// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Antigravity's sessions, against the stand-in for `agy acp` (acp_rpc/tests.rs): never the real agy.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    AgentDefault, EffortLevel, HookEvent, Int, PermissionDecision, QuestionAnswer, SessionInfo, SessionInfoHibernation,
    SessionProfile, SessionStatus, SwitchField, TranscriptBlock, TranscriptEntry, TranscriptEntryRole, TranscriptTurn,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{
    ANTIGRAVITY, AgyImage, AgyInput, AgyOptions, AgyRelay, AgySessions, AgySwitch, Ask, Flavor, KnownModel, LEVELS,
    LOGIN, NOT_WORKING, Opening, QWEN, QWEN_LEVELS, QWEN_LOGIN, QWEN_NO_KEY, Session, agy_version_of,
    gasho_tool_allowed, learn, level_for, ms_of_iso, question_of, reply_of, tool_use,
};
use crate::acp_relay::tests::fake_launch;
use crate::acp_relay::{AgentCommand, Relays, Speaks};
use crate::acp_rpc::tests::{FakeAgy, internal_error, until};
use crate::codex_sessions::Folder;
use crate::mcp::StartOptions;
use crate::orchestration::Isolation;
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::tests::{went, went_without};
use crate::session_args::Tools;
use crate::util::{assert_logged, kept_with, shown_with};

struct Setup {
    _dir: tempfile::TempDir,
    agy: FakeAgy,
    sessions: Arc<AgySessions>,
    events: Arc<Mutex<Vec<HookEvent>>>,
    appended: Arc<Mutex<Vec<TranscriptEntry>>>,
    logged_out: Arc<AtomicUsize>,
    /// The commands the agent began to run: (the session, the command).
    commands: Arc<Mutex<Vec<(String, String)>>>,
    /// The turns told as they began, and what the agent said last in the turns that ended.
    turns: Arc<Mutex<Vec<TranscriptTurn>>>,
    ended: Arc<Mutex<Vec<String>>>,
    file: PathBuf,
    cwd: String,
    /// Whether the sessions started now are given the figures' tools.
    visuals: Arc<AtomicBool>,
    /// Whether they are given set_steps, likewise.
    steps: Arc<AtomicBool>,
    /// The agent's command is gone: its process cannot start.
    missing: Arc<AtomicBool>,
    /// Gasho's hook is in agy's hooks file, and on.
    hook_on: Arc<AtomicBool>,
    /// The agent the sessions run.
    flavor: &'static Flavor,
    /// The setting acp-relay: its sessions' agents run in relays (acp_relay.rs), which run in this process.
    relay_on: Arc<AtomicBool>,
    /// How the relays started from now on speak, and how much they keep while nobody is attached.
    speaks: Arc<Mutex<Speaks>>,
    keep: Option<u64>,
    relays: PathBuf,
}

impl Setup {
    fn new() -> Setup {
        // Under /tmp: the relays' sockets are in it, and the temporary folder of macOS is too deep for their paths.
        let dir = tempfile::Builder::new()
            .prefix("ga")
            .tempdir_in(gasho_os::fs::short_temp())
            .unwrap();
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
            commands: Arc::default(),
            turns: Arc::default(),
            ended: Arc::default(),
            visuals: Arc::default(),
            steps: Arc::default(),
            missing: Arc::default(),
            hook_on: Arc::new(AtomicBool::new(true)),
            flavor: &ANTIGRAVITY,
            relay_on: Arc::default(),
            speaks: Arc::new(Mutex::new(Speaks::this())),
            keep: None,
            relays: PathBuf::new(),
        };
        s.relays = s._dir.path().join("acp-relays").join("antigravity");
        s.sessions = s.make();
        s
    }

    /// The same, with the setting acp-relay on.
    fn relayed(flavor: &'static Flavor) -> Setup {
        let mut s = Setup::new();
        s.flavor = flavor;
        s.relay_on.store(true, Ordering::SeqCst);
        s.sessions = s.make();
        s
    }

    /// The relays that run.
    fn running_relays(&self) -> Vec<String> {
        self.relay_set().names()
    }

    fn relay_set(&self) -> Relays {
        let mut r = Relays::new(self.relays.clone(), fake_launch(self.agy.clone(), self.speaks.clone()));
        if let Some(k) = self.keep {
            r = r.keeping(k);
        }
        r
    }

    /// gasho-daemon ends (as it does to be updated or stopped by the service).
    async fn stop(&self) {
        self.sessions.detach_all().await;
    }

    /// gasho-daemon starts again, with what it kept.
    async fn start_again(&mut self) {
        self.sessions = self.make();
        self.sessions.load().await;
    }

    /// The same, running Qwen Code's flavor.
    fn qwen() -> Setup {
        let mut s = Setup::new();
        s.flavor = &QWEN;
        s.sessions = s.make();
        s
    }

    /// The sessions as gasho-daemon makes them when it starts (again).
    fn make(&self) -> Arc<AgySessions> {
        AgySessions::new(self.options())
    }

    fn options(&self) -> AgyOptions {
        let agy = self.agy.clone();
        let (events, appended, logged_out) = (self.events.clone(), self.appended.clone(), self.logged_out.clone());
        let commands = self.commands.clone();
        let (turns, ended) = (self.turns.clone(), self.ended.clone());
        let (visuals, steps) = (self.visuals.clone(), self.steps.clone());
        let (missing, hook_on) = (self.missing.clone(), self.hook_on.clone());
        AgyOptions {
            flavor: self.flavor,
            file: self.file.clone(),
            version: "1.23.0".into(),
            instructions: Arc::new(|tools: Tools| {
                let mut rule = "worktree のルール".to_string();
                if tools.visuals {
                    rule.push_str("＋図");
                }
                if tools.steps {
                    rule.push_str("＋工程");
                }
                if tools.orchestration {
                    rule.push_str("＋委譲");
                }
                rule
            }),
            mcp: Some(crate::session_args::GashoMcp {
                program: "/opt/gasho/current/gasho-daemon".into(),
                tools: Tools::default(),
                screen: None,
            }),
            mcp_tools: Arc::new(move || Tools {
                visuals: visuals.load(Ordering::SeqCst),
                steps: steps.load(Ordering::SeqCst),
                ..Tools::default()
            }),
            screen_keys: Some(Arc::new(crate::session_args::FakeKeys)),
            start: Arc::new(move |cwd, chat, _account, instructions, read_only, handler| {
                if missing.load(Ordering::SeqCst) {
                    return Err("command not found".into());
                }
                let mut args = vec!["acp".to_string()];
                if !instructions.is_empty() {
                    args.extend(["--append-system-prompt".to_string(), instructions.to_string()]);
                }
                if chat {
                    args.extend(["--agent".to_string(), crate::chat::AGY_CHAT_AGENT.to_string()]);
                }
                if read_only {
                    args.push(READ_ONLY.to_string());
                }
                Ok(agy.connect_in(cwd, &args, handler))
            }),
            hook_on: Arc::new(move || hook_on.load(Ordering::SeqCst)),
            describe: Arc::new(|_| Box::pin(async { Some(Folder::default()) })),
            changed: Arc::new(|| {}),
            event: Arc::new(move |e| events.lock().unwrap().push(e)),
            append: Arc::new(move |_, entries| appended.lock().unwrap().extend(entries)),
            turn: Arc::new(move |_, turn| turns.lock().unwrap().push(turn)),
            turn_ended: Arc::new(move |_, reply| ended.lock().unwrap().push(reply)),
            command: Arc::new(move |id, c| commands.lock().unwrap().push((id.into(), c.into()))),
            logged_out: Arc::new(move |_| {
                logged_out.fetch_add(1, Ordering::SeqCst);
            }),
            models_changed: Arc::new(|| {}),
            relay: Some(AgyRelay {
                relays: Arc::new(self.relay_set()),
                on: {
                    let on = self.relay_on.clone();
                    Arc::new(move || on.load(Ordering::SeqCst))
                },
                command: Arc::new(|cwd, chat, _account, instructions, read_only| {
                    let mut args = vec!["acp".to_string()];
                    if !instructions.is_empty() {
                        args.extend(["--append-system-prompt".to_string(), instructions.to_string()]);
                    }
                    if chat {
                        args.extend(["--agent".to_string(), crate::chat::AGY_CHAT_AGENT.to_string()]);
                    }
                    if read_only {
                        args.push(READ_ONLY.to_string());
                    }
                    Ok(AgentCommand {
                        bin: "agy".into(),
                        args,
                        cwd: cwd.into(),
                        env: Vec::new(),
                    })
                }),
            }),
            resolve_account: None,
            sandbox_probe: None,
        }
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
                    TranscriptBlock::Text { text, .. } => Some((role, text)),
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

/// The word the stand-in is started with where agy's hooks are told to refuse its writes.
const READ_ONLY: &str = "(read-only)";

fn blank() -> AgyOptions {
    AgyOptions {
        flavor: &super::ANTIGRAVITY,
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

/// Switches to the thinking level nearest to an effort level of Claude Code's.
fn effort(level: &str) -> AgySwitch {
    AgySwitch {
        effort: Some(level.into()),
        ..AgySwitch::default()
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
    // The model by its id, as agy lists it (AgentInfo.models), and its thinking level as agy names it.
    assert_eq!(info.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(info.agent_effort.as_deref(), Some("high"));
    assert_eq!(info.effort, Some(EffortLevel::High));
    assert_eq!(info.context.as_ref().map(|c| c.size.0), Some(1_048_576));
    let skills = s.sessions.skills(&id).skills.unwrap();
    assert_eq!(
        skills.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
        ["goal", "compact"]
    );

    let r = s.sessions.input(&id, said("こんにちは"), &AgySwitch::default()).await;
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

// 4rtofl/Gasho.Daemon#554, #577: the screens read in them which sessions were started, and how each goes.
#[tokio::test]
async fn the_answers_of_orchestration_delegate_and_collect_are_shown_whole_and_the_other_tools_answers_are_cut() {
    let s = Setup::new();
    let id = s.launch().await;
    let answer = crate::orchestration::tests::long_replies();
    for (tool, shown) in [
        ("mcp_gasho_orchestration_delegate", answer.clone()),
        ("mcp_gasho_orchestration_collect", answer.clone()),
        ("mcp_gasho_orchestration_roster", crate::util::clip(&answer, 2000)),
    ] {
        s.agy.world.lock().unwrap().tool = Some((tool, answer.clone()));
        let r = s.sessions.input(&id, said("道具を使って"), &AgySwitch::default()).await;
        assert!(r.ok, "{r:?}");
        let result = (User, format!("tool_result false {shown}"));
        until(|| s.texts(&id).contains(&result)).await;
        s.idle(&id).await;
    }
}

/// What agy 1.6.2 tells of a call of the tool `tool` of an MCP server, as of agy_checks, with its answer.
fn agy_answers(server: &str, tool: &str, answer: &Value) -> Vec<Value> {
    let update = |kind: &str, status: &str| {
        json!({ "sessionUpdate": kind, "toolCallId": format!("{server}-{tool}"), "name": "call_mcp_tool", "kind": "other",
            "title": format!("MCP Tool {tool}"), "status": status,
            "rawInput": { "Arguments": {}, "ServerName": server, "ToolName": tool } })
    };
    let mut done = update("tool_call_update", "completed");
    done["content"] = answer.clone();
    vec![update("tool_call", "in_progress"), done]
}

/// What Qwen Code 0.30.3 tells of one, as of qwen_checks.
fn qwen_answers(server: &str, tool: &str, answer: &Value) -> Vec<Value> {
    let update = |kind: &str, status: &str| {
        json!({ "sessionUpdate": kind, "toolCallId": format!("{server}-{tool}"), "kind": "other", "title": tool,
            "status": status, "rawInput": {}, "_meta": { "toolName": format!("mcp__{server}__{tool}") } })
    };
    let mut preparing = update("tool_call", "pending");
    preparing["_meta"]["phase"] = json!("preparing");
    let mut done = update("tool_call_update", "completed");
    done["content"] = answer.clone();
    vec![preparing, update("tool_call_update", "in_progress"), done]
}

// 4rtofl/Gasho.Daemon#577
#[tokio::test]
async fn the_answers_on_subtasks_are_shown_whole_as_agy_and_qwen_code_name_the_tools_and_those_of_others_are_cut() {
    type Told = fn(&str, &str, &Value) -> Vec<Value>;
    let answer = crate::orchestration::tests::long_replies();
    let content = json!([{ "type": "content", "content": { "type": "text", "text": answer } }]);
    let cut = crate::util::clip(&answer, 2000);
    for (s, told) in [
        (Setup::new(), agy_answers as Told),
        (Setup::qwen(), qwen_answers as Told),
    ] {
        let id = s.launch().await;
        s.sessions.input(&id, said("区切り"), &AgySwitch::default()).await;
        until(|| s.agy.received("session/prompt").len() == 1).await;
        for (server, tool) in [
            ("gasho", "orchestration_delegate"),
            ("gasho", "orchestration_collect"),
            ("gasho", "orchestration_roster"),
            ("other", "orchestration_collect"),
        ] {
            for update in told(server, tool, &content) {
                s.agy.tell(&id, update);
            }
        }
        s.agy.release();
        until(|| s.events().contains(&"Stop".to_string())).await;
        s.idle(&id).await;
        let shown: Vec<String> = s
            .texts(&id)
            .into_iter()
            .filter_map(|(_, t)| t.strip_prefix("tool_result false ").map(String::from))
            .collect();
        assert_eq!(shown.iter().collect::<Vec<_>>(), [&answer, &answer, &cut, &cut]);
    }
}

// ---- the calls of Gasho's tools by agy's call_mcp_tool (4rtofl/Gasho.Daemon#661) ----

/// The name, the input and the summary of the call that `raw` is given to call_mcp_tool for, as the conversation shows
/// it.
fn shown_call(raw: &Value) -> (String, Value, Option<String>) {
    let update = json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "call_mcp_tool", "kind": "other",
        "title": "MCP Tool set_steps", "status": "in_progress", "rawInput": raw });
    let Some(TranscriptBlock::ToolUse {
        name, input, summary, ..
    }) = tool_use(&update)
    else {
        panic!("a tool use");
    };
    (name, serde_json::from_str(&input).unwrap(), summary)
}

#[test]
fn a_call_of_gashos_tool_by_call_mcp_tool_is_shown_as_the_tools_own() {
    let steps = json!({ "steps": [{ "title": "入口を調べる", "status": "in_progress" }] });
    let summary = Some("MCP Tool set_steps".to_string());
    for (raw, input) in [
        (
            json!({ "ServerName": "gasho", "ToolName": "set_steps", "Arguments": steps }),
            steps.clone(),
        ),
        (
            json!({ "ServerName": "gasho", "ToolName": " set_steps ", "Arguments": steps }),
            steps.clone(),
        ),
        (json!({ "ServerName": "gasho", "ToolName": "set_steps" }), json!({})),
        (
            json!({ "ServerName": "gasho", "ToolName": "set_steps", "Arguments": null }),
            json!({}),
        ),
    ] {
        assert_eq!(
            shown_call(&raw),
            ("mcp__gasho__set_steps".into(), input, summary.clone()),
            "{raw}"
        );
    }
}

#[test]
fn a_call_by_call_mcp_tool_of_another_server_or_not_formed_so_is_shown_as_it_is() {
    for raw in [
        json!({ "ServerName": "other", "ToolName": "set_steps", "Arguments": { "steps": [] } }),
        json!({ "ToolName": "set_steps", "Arguments": {} }),
        json!({ "ServerName": "gasho", "ToolName": "set_steps", "Arguments": [1] }),
        json!({ "ServerName": "gasho", "ToolName": "set_steps", "Arguments": "{}" }),
        json!({ "ServerName": "gasho", "ToolName": " ", "Arguments": {} }),
        json!({ "ServerName": "gasho", "ToolName": 1, "Arguments": {} }),
        json!({ "ServerName": "gasho", "Arguments": {} }),
    ] {
        let (name, input, _) = shown_call(&raw);
        assert_eq!((name.as_str(), &input), ("call_mcp_tool", &raw));
    }
}

#[tokio::test]
async fn a_set_steps_that_failed_in_agy_is_a_result_that_is_an_error() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("区切り"), &AgySwitch::default()).await;
    until(|| s.agy.received("session/prompt").len() == 1).await;
    let content = json!([{ "type": "content", "content": { "type": "text", "text": "steps が空です。" } }]);
    let mut updates = agy_answers("gasho", "set_steps", &content);
    updates[1]["status"] = json!("failed");
    for update in updates {
        s.agy.tell(&id, update);
    }
    s.agy.release();
    until(|| s.events().contains(&"Stop".to_string())).await;
    s.idle(&id).await;
    let texts = s.texts(&id);
    assert!(
        texts.contains(&(Assistant, "tool_use mcp__gasho__set_steps".into())),
        "{texts:?}"
    );
    assert!(
        texts.contains(&(User, "tool_result true steps が空です。".into())),
        "{texts:?}"
    );
}

// A gasho-daemon before #661 kept the calls as agy told them.
#[tokio::test]
async fn the_calls_of_gashos_tools_kept_as_agy_told_them_are_named_as_the_tools_own_when_loaded() {
    let mut s = Setup::new();
    let id = "11111111-1111-4111-8111-111111111111";
    let steps = json!({ "steps": [{ "title": "入口を調べる", "status": "in_progress" }] });
    let whole = |server: &str| json!({ "ServerName": server, "ToolName": "set_steps", "Arguments": steps }).to_string();
    let other = whole("other");
    let cut = format!("{}… (+9 chars)", &whole("gasho")[..40]);
    let call = |id: &str, input: &str| json!({ "type": "tool_use", "id": id, "name": "call_mcp_tool", "input": input, "summary": "MCP Tool set_steps" });
    let blocks = [call("c1", &whole("gasho")), call("c2", &cut), call("c3", &other)];
    let kept = json!([{ "sessionId": id, "cwd": s.cwd, "launchedAt": 1,
        "entries": [{ "uuid": "u1", "role": "assistant", "blocks": blocks }] }]);
    std::fs::write(&s.file, kept.to_string()).unwrap();
    s.start_again().await;

    let calls: Vec<(String, String, String)> = s
        .sessions
        .page(id, None, 100)
        .0
        .into_iter()
        .flat_map(|e| e.blocks)
        .filter_map(|b| match b {
            TranscriptBlock::ToolUse {
                id,
                name,
                input,
                summary,
                ..
            } => {
                assert_eq!(summary.as_deref(), Some("MCP Tool set_steps"));
                Some((id.unwrap(), name, input))
            }
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("c1", "mcp__gasho__set_steps")
    );
    assert_eq!(serde_json::from_str::<Value>(&calls[0].2).unwrap(), steps);
    assert_eq!(calls[1], ("c2".into(), "call_mcp_tool".into(), cut));
    assert_eq!(calls[2], ("c3".into(), "call_mcp_tool".into(), other));
}

/// Gasho's hook answers force_ask to a file written into /tmp (agy_hooks.rs): agy asks as for a command, with the same
/// two options (agy 1.5.26), and a write denied fails.
#[tokio::test]
async fn a_write_outside_the_folder_that_the_hook_asks_about_is_allowed_or_denied_in_gasho() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions
        .input(&id, said("/tmp に書いて"), &AgySwitch::default())
        .await;
    let p = s.waiting(&id).await;
    let req = &s.info(&id).permission_requests.unwrap()[0];
    assert_eq!(req.tool_name, "write_file");
    assert!(req.input.contains("/tmp/agy-check.txt"), "{}", req.input);
    assert_eq!(s.sessions.answer(&id, &p, PermissionDecision::Deny, None), None);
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
    assert_eq!(answered.unwrap()["result"]["outcome"]["optionId"], json!("deny"));
}

#[tokio::test]
async fn a_permission_is_allowed_once_or_denied_once_and_always_is_refused() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("権限を試す"), &AgySwitch::default()).await;
    let p = s.waiting(&id).await;
    let info = s.info(&id);
    assert_eq!(info.status, SessionStatus::Waiting);
    let req = &info.permission_requests.unwrap()[0];
    assert_eq!(req.tool_name, "run_command");
    assert_eq!(req.summary.as_deref(), Some("touch x.txt"));
    assert!(req.always.is_none());
    assert!(req.input.contains("\"CommandLine\": \"touch x.txt\""));
    // The command is told once, as it begins (gasho-daemon reads `gasho-daemon session wait` from it).
    assert_eq!(*s.commands.lock().unwrap(), [(id.clone(), "touch x.txt".to_string())]);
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

    s.sessions
        .input(&id, said("もう一度権限を"), &AgySwitch::default())
        .await;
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
    s.sessions.input(&id, said("質問して"), &AgySwitch::default()).await;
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
    s.sessions
        .input(&id, said("質問して（番号なし）"), &AgySwitch::default())
        .await;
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

    s.sessions.input(&id, said("また質問して"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("権限を"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
    until(|| s.agy.received("session/prompt").len() == 1).await;
    let r = s
        .sessions
        .input(&id, said("ついでにこれも"), &AgySwitch::default())
        .await;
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
    // One turn, told as it began: the message sent while agy worked is more of it (queued), and its end is told with
    // what agy said last, to title it.
    let entries = s.sessions.page(&id, None, 100).0;
    assert_eq!(entries[2].queued, Some(true));
    assert_eq!(entries[0].queued, None);
    let turns = s.sessions.turns(&id).unwrap();
    assert_eq!(
        turns
            .iter()
            .map(|t| (t.index.0, t.prompt.as_str(), t.answer.as_deref()))
            .collect::<Vec<_>>(),
        [(0, "長く書いて", Some("書きおわり。"))]
    );
    let told: Vec<String> = s.turns.lock().unwrap().iter().map(|t| t.uuid.clone()).collect();
    assert_eq!(told, [entries[0].uuid.clone()]);
    until(|| !s.ended.lock().unwrap().is_empty()).await;
    assert_eq!(*s.ended.lock().unwrap(), ["書きおわり。足された発言：ついでにこれも"]);

    // The next message begins a turn of its own.
    s.sessions.input(&id, said("次"), &AgySwitch::default()).await;
    s.idle(&id).await;
    until(|| s.ended.lock().unwrap().len() == 2).await;
    let turns = s.sessions.turns(&id).unwrap();
    assert_eq!(turns.iter().map(|t| t.index.0).collect::<Vec<_>>(), [0, 4]);
    assert_eq!(s.turns.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn the_inputs_waiting_while_a_session_comes_back_are_listed_and_may_be_cancelled_until_they_are_sent() {
    let s = Setup::new();
    let id = hibernated(&s).await;
    let gate = hold(&s, "session/resume");
    s.sessions.wake(&id);
    until(|| s.agy.received("session/resume").len() == 1).await;
    let input = |id: &str, text: &str| AgyInput {
        id: Some(id.into()),
        files: vec!["/att/1765000000000-0-notes.txt".into()],
        ..said(text)
    };
    for (r, text) in [("r1", "戻ったら"), ("r2", "これも")] {
        let sent = s.sessions.input(&id, input(r, text), &AgySwitch::default()).await;
        assert_eq!(sent.queued, Some(true));
    }
    let listed = |s: &Setup| {
        s.info(&id)
            .queued_inputs
            .unwrap_or_default()
            .into_iter()
            .map(|w| (w.id, w.text, w.files.unwrap_or_default(), w.next))
            .collect::<Vec<_>>()
    };
    // The first begins a turn; the next goes into it, as it is sent while agy works.
    let files = vec!["notes.txt".to_string()];
    assert_eq!(
        listed(&s),
        [
            ("r1".into(), "戻ったら".into(), files.clone(), true),
            ("r2".into(), "これも".into(), files.clone(), false)
        ]
    );
    assert!(s.sessions.cancel_input(&id, "r2").await);
    assert!(!s.sessions.cancel_input(&id, "r9").await);
    assert_eq!(listed(&s).len(), 1);
    gate.notify_one();
    until(|| s.info(&id).queued_inputs.is_some_and(|q| q.is_empty())).await;
    // Sent: it can no longer be cancelled.
    assert!(!s.sessions.cancel_input(&id, "r1").await);
}

#[tokio::test]
async fn renaming_is_kept_by_gasho_and_removing_closes_the_conversation_which_stays_with_agy() {
    let s = Setup::new();
    let id = s.launch().await;
    assert!(s.sessions.rename(&id, "調べもの").await.ok);
    assert_eq!(s.info(&id).name.as_deref(), Some("調べもの"));
    // Not named again after its first message.
    s.sessions.input(&id, said("最初の発言"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("覚えて"), &AgySwitch::default()).await;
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
    let r = again.input(&id, said("続けて"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    s.sessions.input(&id, said("起きて"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("もう一度"), &AgySwitch::default()).await;
    until(|| s.texts(&id).last().unwrap().1 == "応答：もう一度（text）").await;
}

#[tokio::test]
async fn without_a_login_the_launch_says_how_to_log_in_and_nothing_is_kept() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().logged_in = false;
    let e = s.sessions.launch(&s.cwd, None, None, None).await.unwrap_err();
    // What was asked of agy, and its code, for the files of the log (4rtofl/Gasho.Daemon#637).
    assert_eq!(crate::util::kept(&e), "session/new: … (code -32000)");
    let e = crate::util::shown(&e);
    assert_eq!(e, LOGIN);
    assert!(e.contains("agy acp --login"));
    assert_eq!(s.logged_out.load(Ordering::SeqCst), 1);
    assert!(s.sessions.sessions().is_empty());
    until(|| s.agy.world.lock().unwrap().running == 0).await;
}

// Qwen Code 0.30.0's words for each (4rtofl/Gasho.Epic#835): its model has no key, or there is no model.
#[tokio::test]
async fn qwen_code_without_its_api_key_says_where_the_key_goes_and_without_a_model_how_to_set_one() {
    let s = Setup::qwen();
    {
        let mut w = s.agy.world.lock().unwrap();
        w.logged_in = false;
        w.login_message = Some(
            "Authentication required: Authentication failed: Missing credentials for modelProviders model 'm'. \
             Current configured envKey: 'M_KEY'. Set that environment variable, or update modelProviders.openai[].envKey.",
        );
    }
    let e = s.sessions.launch(&s.cwd, None, None, None).await.unwrap_err();
    let e = crate::util::shown(&e);
    assert_eq!(e, QWEN_NO_KEY);
    assert!(e.contains("~/.qwen/.env"));
    assert_eq!(s.logged_out.load(Ordering::SeqCst), 1);
    s.agy.world.lock().unwrap().login_message =
        Some("Authentication required: Use /auth to sign in or configure a model first.");
    let e = s.sessions.launch(&s.cwd, None, None, None).await.unwrap_err();
    assert_eq!(crate::util::shown(&e), QWEN_LOGIN);
}

#[tokio::test]
async fn a_closed_conversation_says_so_when_it_is_sent_to() {
    let s = Setup::new();
    let id = s.launch().await;
    s.agy.world.lock().unwrap().closed.insert(id.clone());
    s.sessions.input(&id, said("まだいる？"), &AgySwitch::default()).await;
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
        id: None,
        text: "これを見て".into(),
        images: vec![AgyImage {
            mime_type: "image/png".into(),
            path: "/a/shot.png".into(),
            data: "iVBORw0KGgo=".into(),
        }],
        files: vec!["/a/notes.txt".into(), "/a/my notes #2 100%.txt".into()],
        ..AgyInput::default()
    };
    s.sessions.input(&id, input, &AgySwitch::default()).await;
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
    s.sessions.input(&id, said("上げて"), &effort("max")).await;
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
    let id = s
        .sessions
        .reopen("11111111-1111-4111-8111-111111111111", &|_| false, None)
        .await
        .unwrap();
    assert_eq!(s.agy.received("session/load").len(), 1);
    assert_eq!(
        s.texts(&id),
        [(User, "前の質問".into()), (Assistant, "前の答え".into())]
    );
    // What agy gives back goes to the browsers once each, as it comes.
    let appended: Vec<_> = s.appended.lock().unwrap().iter().map(|e| e.role).collect();
    assert_eq!(appended, [User, Assistant]);
    assert_eq!(s.info(&id).name.as_deref(), Some("前の会話"));
    assert!(
        s.sessions
            .reopen("33333333-3333-4333-8333-333333333333", &|_| false, None)
            .await
            .is_err()
    );
}

#[test]
fn qwen_code_turns_thinking_off_only_when_asked_by_name_and_never_shows_its_default_as_an_effort() {
    let offered: Vec<String> = ["none", "low", "high", "xhigh"].map(String::from).to_vec();
    assert_eq!(level_for(&QWEN_LEVELS, "none", &offered).as_deref(), Some("none"));
    // An effort level of Claude Code's goes to the nearest level that thinks, never to "none".
    assert_eq!(level_for(&QWEN_LEVELS, "medium", &offered).as_deref(), Some("low"));
    assert_eq!(level_for(&QWEN_LEVELS, "low", &offered[2..]).as_deref(), Some("high"));
    assert_eq!(level_for(&QWEN_LEVELS, "max", &offered).as_deref(), Some("xhigh"));
    assert_eq!(level_for(&QWEN_LEVELS, "none", &offered[1..]), None);
    // agy has no "none".
    assert_eq!(level_for(&LEVELS, "none", &offered), None);

    // A model whose provider default is not one of its levels: "default" is neither a level nor its default.
    let config = json!([
        { "id": "model", "category": "model", "currentValue": "qwen4", "options": [{ "value": "qwen4", "name": "Qwen4" }] },
        { "id": "reasoning_effort", "category": "thought_level", "currentValue": "default", "options": [
            { "value": "none" }, { "value": "default" }, { "value": "low" }, { "value": "high" }] },
    ]);
    let mut known = Vec::new();
    assert!(learn(&mut known, &config, true));
    let model = known[0].agent_model(&QWEN_LEVELS);
    assert_eq!(model.efforts, ["none", "low", "high"]);
    assert_eq!(model.default_effort, None);
    let unknown = KnownModel {
        id: "m".into(),
        ..KnownModel::default()
    };
    assert_eq!(unknown.agent_model(&QWEN_LEVELS).efforts, QWEN_LEVELS);
}

#[test]
fn qwen_code_s_shell_command_is_read_from_the_update_that_gives_its_input_not_from_the_call_it_prepares() {
    // As Qwen Code 0.30.0 told `echo` run in its shell: first the call, being prepared, then its input.
    let preparing = json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "status": "pending", "title": "Shell",
        "kind": "execute", "rawInput": {}, "_meta": { "toolName": "run_shell_command", "phase": "preparing" } });
    let given = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress",
        "title": "Shell: echo hi (Say hi)", "kind": "execute",
        "rawInput": { "command": "echo hi", "description": "Say hi" }, "_meta": { "toolName": "run_shell_command" } });
    assert!(super::preparing(&preparing));
    assert!(!super::preparing(&given));
    assert_eq!(super::command_line(&preparing), None);
    assert_eq!(super::command_line(&given).as_deref(), Some("echo hi"));
    let Some(TranscriptBlock::ToolUse {
        name, summary, input, ..
    }) = super::tool_use(&given)
    else {
        panic!()
    };
    assert_eq!(name, "run_shell_command");
    assert_eq!(summary.as_deref(), Some("Shell: echo hi (Say hi)"));
    assert!(input.contains("echo hi"));
    // Another tool's `command` is no command of a shell.
    let other = json!({ "toolCallId": "c2", "rawInput": { "command": "x" }, "_meta": { "toolName": "web_fetch" } });
    assert_eq!(super::command_line(&other), None);
}

#[tokio::test]
async fn a_session_of_qwen_code_is_started_with_the_rule_as_an_argument_and_tells_its_agent() {
    let s = Setup::qwen();
    let id = s.launch().await;
    let world = s.agy.world.lock().unwrap();
    let (_, args) = world.starts.last().unwrap().clone();
    let at = args
        .iter()
        .position(|a| a == "--append-system-prompt")
        .expect("the rule");
    assert_eq!(args[at + 1], "worktree のルール");
    // Not in session/new's _meta, which only agy reads.
    assert_eq!(world.conversations[&id].append, None);
    drop(world);
    assert_eq!(s.info(&id).agent, Some(gasho_protocol::AgentKind::Qwen));
    // Qwen Code's mode is left as it is.
    assert!(modes_set(&s, &id).is_empty());
}

#[test]
fn levels_versions_and_times_are_read_as_agy_gives_them() {
    let all: Vec<String> = ["low", "medium", "high", "xhigh"].map(String::from).to_vec();
    // Nothing as low: the lowest it has.
    assert_eq!(level_for(&LEVELS, "low", &all[2..]).as_deref(), Some("high"));
    assert_eq!(level_for(&LEVELS, "low", &["fast".to_string()]), None);
    let three = &all[..3];
    assert_eq!(level_for(&LEVELS, "max", &all).as_deref(), Some("xhigh"));
    assert_eq!(level_for(&LEVELS, "max", three).as_deref(), Some("high"));
    assert_eq!(level_for(&LEVELS, "xhigh", three).as_deref(), Some("high"));
    assert_eq!(level_for(&LEVELS, "low", three).as_deref(), Some("low"));
    assert_eq!(level_for(&LEVELS, "nonsense", three), None);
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
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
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
    let r = s.sessions.input(&id, said("戻る途中"), &AgySwitch::default()).await;
    assert_eq!(r.queued, Some(true));
    // About to be sent: an update waits for it.
    assert_eq!(s.sessions.waiting_inputs(), 1);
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
    assert_eq!(s.info(&id).pending_inputs.map(|p| p.0), Some(1));
    assert!(s.texts(&id).is_empty());
}

#[tokio::test]
async fn an_update_does_not_wait_for_an_input_kept_by_a_session_that_cannot_start_and_it_is_sent_once_it_can() {
    let mut s = Setup::qwen();
    let id = hibernated(&s).await;
    let failed = |s: &Setup| {
        let info = s.info(&id);
        info.hibernation == Some(SessionInfoHibernation::Hibernated) && info.resume_error.is_some()
    };
    s.missing.store(true, Ordering::SeqCst);
    let r = s.sessions.input(&id, said("残る発言"), &AgySwitch::default()).await;
    assert_eq!(r.queued, Some(true));
    until(|| failed(&s)).await;
    assert_eq!(s.info(&id).pending_inputs.map(|p| p.0), Some(1));
    assert_eq!(s.sessions.waiting_inputs(), 0);

    // Updated while it still cannot start: the input is kept, and does not hold back the next update either.
    s.stop().await;
    s.start_again().await;
    until(|| failed(&s)).await;
    assert_eq!(s.info(&id).pending_inputs.map(|p| p.0), Some(1));
    assert_eq!(s.sessions.waiting_inputs(), 0);

    s.missing.store(false, Ordering::SeqCst);
    s.sessions.wake(&id);
    received_prompt(&s, &id, "残る発言").await;
    assert_eq!(s.info(&id).pending_inputs, None);
}

#[tokio::test]
async fn a_page_of_a_negative_size_is_empty() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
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
        id: None,
        text: "見て".into(),
        images: vec![AgyImage {
            mime_type: "image/png".into(),
            path: "/nonexistent/shot.png".into(),
            data: String::new(),
        }],
        files: vec![],
        ..AgyInput::default()
    };
    assert!(s.sessions.input(&id, input, &AgySwitch::default()).await.ok);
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
        always: None,
    };
    assert!(reply_of(&ask, PermissionDecision::Deny, None).is_err());
}

#[tokio::test]
async fn an_agy_that_ends_right_after_starting_a_conversation_is_kept_as_hibernated() {
    let s = Setup::new();
    let mut o = blank();
    o.file = s.file.clone();
    o.describe = Arc::new(|_| Box::pin(async { Some(Folder::default()) }));
    o.start = Arc::new(|_, _, _, _, _, handler| {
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
    let first = tokio::spawn(async move { me.input(&i, said("下げて"), &effort("low")).await });
    until(|| set(&s).len() == 1).await;
    // The session runs, and is about to be sent it: an update waits for it.
    assert_eq!(s.sessions.waiting_inputs(), 1);
    s.sessions.input(&id, said("次"), &AgySwitch::default()).await;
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
    let first = tokio::spawn(async move { me.input(&i, said("下げて"), &effort("low")).await });
    until(|| set(&s).len() == 1).await;
    {
        // Removed, and opened again under the same id (a past conversation), meanwhile.
        let mut inner = s.sessions.lock();
        let old = inner.sessions.shift_remove(&id).unwrap();
        inner.serial += 1;
        let serial = inner.serial;
        let mut saved = old.saved.clone();
        saved.queue.clear();
        inner.sessions.insert(
            id.clone(),
            Session::new(serial, saved, gasho_protocol::AgentKind::Antigravity),
        );
    }
    gate.notify_one();
    first.await.expect("the input ends without a panic");
    s.sessions.input(&id, said("入れ直した後"), &AgySwitch::default()).await;
    until(|| {
        s.agy
            .received("session/prompt")
            .iter()
            .any(|p| p["params"]["prompt"][0]["text"] == json!("入れ直した後"))
    })
    .await;
}

// ---- models ----

/// Switches to one of agy's models, and to one of its thinking levels.
fn to(model: Option<&str>, level: Option<&str>) -> AgySwitch {
    AgySwitch {
        model: model.map(String::from),
        agent_effort: level.map(String::from),
        ..AgySwitch::default()
    }
}

/// The models Gasho lists: (id, its levels, its default level).
fn listed(sessions: &AgySessions) -> Vec<(String, Vec<String>, Option<String>)> {
    sessions
        .models()
        .unwrap_or_default()
        .into_iter()
        .map(|m| (m.id, m.efforts, m.default_effort))
        .collect()
}

/// The set_config_option sent to agy but its mode's: (configId, value).
fn set(s: &Setup) -> Vec<(String, String)> {
    s.agy
        .received("session/set_config_option")
        .iter()
        .map(|m| {
            let p = &m["params"];
            (
                p["configId"].as_str().unwrap().into(),
                p["value"].as_str().unwrap().into(),
            )
        })
        .filter(|(config, _)| config != "mode")
        .collect()
}

/// The modes set of a session (set_config_option of "mode"), in order.
fn modes_set(s: &Setup, id: &str) -> Vec<String> {
    s.agy
        .received("session/set_config_option")
        .iter()
        .filter(|m| m["params"]["sessionId"] == json!(id) && m["params"]["configId"] == json!("mode"))
        .map(|m| m["params"]["value"].as_str().unwrap().to_string())
        .collect()
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.into(), b.into())
}

#[tokio::test]
async fn the_models_are_learnt_from_the_sessions_of_agy_kept_and_listed_before_agy_runs_again() {
    let s = Setup::new();
    // Nothing is known before a session of agy has run.
    assert_eq!(s.sessions.models(), None);
    let id = s.launch().await;
    let models = listed(&s.sessions);
    assert_eq!(models.len(), 8);
    let all: Vec<String> = ["low", "medium", "high", "xhigh"].map(String::from).to_vec();
    // The model a conversation starts on: its levels, and its default (session/new is at agy's defaults).
    assert_eq!(models[0], ("gemini-4-neon".into(), all.clone(), Some("high".into())));
    // One no session has run on yet: all of agy's levels, no default.
    let sonnet = models.iter().find(|m| m.0 == "claude-sonnet-5-5").unwrap().clone();
    assert_eq!(sonnet, ("claude-sonnet-5-5".into(), all.clone(), None));
    assert_eq!(s.sessions.models().unwrap()[7].name, "Claude Sonnet 5.5");

    // Switched to it, its levels are known (config_option_update).
    let r = s
        .sessions
        .input(&id, said("切り替えて"), &to(Some("claude-sonnet-5-5"), None))
        .await;
    assert!(r.ok && r.warning.is_none(), "{r:?}");
    s.idle(&id).await;
    let sonnet = listed(&s.sessions)
        .into_iter()
        .find(|m| m.0 == "claude-sonnet-5-5")
        .unwrap();
    assert_eq!(sonnet.1, ["low", "medium", "high"]);
    let info = s.info(&id);
    assert_eq!(
        (info.model.as_deref(), info.agent_effort.as_deref()),
        (Some("claude-sonnet-5-5"), Some("high"))
    );

    // Kept: gasho-daemon started again lists them before agy runs, and the session's model with them.
    let file = s.file.with_file_name("antigravity-models.json");
    until(|| std::fs::read_to_string(&file).is_ok_and(|t| t.contains("\"levels\":[\"low\",\"medium\",\"high\"]")))
        .await;
    until(|| std::fs::read_to_string(&s.file).is_ok_and(|t| t.contains("claude-sonnet-5-5"))).await;
    let again = s.make();
    again.load().await;
    assert_eq!(listed(&again), listed(&s.sessions));
    let info = again.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info.hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(
        (info.model.as_deref(), info.agent_effort.as_deref()),
        (Some("claude-sonnet-5-5"), Some("high"))
    );
}

#[tokio::test]
async fn switching_the_model_keeps_the_thinking_level_agy_gives_and_the_level_asked_for_goes_after_it() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("最も高く"), &to(None, Some("xhigh"))).await;
    s.idle(&id).await;
    // Sonnet has no "xhigh": agy takes the nearest below, and Gasho takes what agy says.
    s.sessions
        .input(&id, said("Sonnet で"), &to(Some("claude-sonnet-5-5"), None))
        .await;
    s.idle(&id).await;
    assert_eq!(
        set(&s),
        [pair("thought_level", "xhigh"), pair("model", "claude-sonnet-5-5")]
    );
    let info = s.info(&id);
    assert_eq!(
        (info.model.as_deref(), info.agent_effort.as_deref()),
        (Some("claude-sonnet-5-5"), Some("high"))
    );
    // A model and a level together: the model first, then the level asked for.
    s.sessions
        .input(&id, said("Neon で低く"), &to(Some("gemini-4-neon"), Some("low")))
        .await;
    s.idle(&id).await;
    assert_eq!(
        set(&s)[2..],
        [pair("model", "gemini-4-neon"), pair("thought_level", "low")]
    );
    // An effort level of Claude Code's: the nearest level the model has.
    s.sessions.input(&id, said("最大"), &effort("max")).await;
    s.idle(&id).await;
    assert_eq!(s.agy.conversation(&id).unwrap().level, "xhigh");
    assert_eq!(s.info(&id).effort, Some(EffortLevel::Xhigh));
}

#[tokio::test]
async fn a_model_without_thinking_levels_takes_none_and_the_level_is_not_set_again_on_it() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("低く"), &to(None, Some("low"))).await;
    s.idle(&id).await;
    let r = s
        .sessions
        .input(&id, said("Orchestrator で"), &to(Some("gemini-pro-orchestrator"), None))
        .await;
    assert!(r.ok && r.warning.is_none(), "{r:?}");
    s.idle(&id).await;
    let info = s.info(&id);
    assert_eq!(
        (info.model.as_deref(), info.agent_effort.as_deref(), info.effort),
        (Some("gemini-pro-orchestrator"), None, None)
    );
    // Known to have none: listed so, and a level asked for on it is refused; an effort level of Claude Code's is
    // sent with a warning.
    let orchestrator = listed(&s.sessions)
        .into_iter()
        .find(|m| m.0 == "gemini-pro-orchestrator")
        .unwrap();
    assert_eq!(orchestrator, ("gemini-pro-orchestrator".into(), vec![], None));
    let r = s.sessions.input(&id, said("x"), &to(None, Some("low"))).await;
    assert_eq!(r.error.as_deref(), Some("この Effort は、このモデルでは選べません。"));
    let r = s.sessions.input(&id, said("上げて"), &effort("high")).await;
    assert_eq!(
        r.warning.as_deref(),
        Some("思考レベルを切り替えられませんでした：このモデルには、思考レベルがありません。")
    );
    s.idle(&id).await;

    // Back from hibernating: the model is set again, and no level on it.
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    let before = set(&s).len();
    s.sessions.input(&id, said("起きて"), &AgySwitch::default()).await;
    until(|| s.texts(&id).last().unwrap().1 == "応答：起きて（text）").await;
    s.idle(&id).await;
    assert_eq!(set(&s)[before..], [pair("model", "gemini-pro-orchestrator")]);
    assert_eq!(s.info(&id).agent_effort, None);

    // Switched from it, a model takes its default level, which Gasho learns.
    s.sessions
        .input(&id, said("Hydrogen で"), &to(Some("gemini-4-hydrogen"), None))
        .await;
    s.idle(&id).await;
    let hydrogen = listed(&s.sessions)
        .into_iter()
        .find(|m| m.0 == "gemini-4-hydrogen")
        .unwrap();
    assert_eq!(hydrogen.2.as_deref(), Some("medium"));
    assert_eq!(s.info(&id).agent_effort.as_deref(), Some("medium"));

    // gasho-daemon started again: a session on a model without levels shows none before agy runs.
    s.sessions
        .input(&id, said("戻して"), &to(Some("gemini-pro-orchestrator"), None))
        .await;
    s.idle(&id).await;
    until(|| std::fs::read_to_string(&s.file).is_ok_and(|t| t.contains("\"model\":\"gemini-pro-orchestrator\""))).await;
    let file = s.file.with_file_name("antigravity-models.json");
    until(|| std::fs::read_to_string(&file).is_ok_and(|t| t.contains("\"levels\":[]"))).await;
    let again = s.make();
    again.load().await;
    let info = again.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(
        (info.model.as_deref(), info.agent_effort.as_deref()),
        (Some("gemini-pro-orchestrator"), None)
    );
}

#[tokio::test]
async fn a_model_agy_does_not_offer_or_a_level_the_model_has_not_is_refused_and_nothing_is_sent() {
    let s = Setup::new();
    let id = s.launch().await;
    let r = s.sessions.input(&id, said("x"), &to(Some("gpt-z"), None)).await;
    assert_eq!(
        r.error.as_deref(),
        Some("このモデルは、この working server の Antigravity にありません。")
    );
    // Gasho does not know "ultra".
    let r = s.sessions.input(&id, said("x"), &to(None, Some("ultra"))).await;
    assert_eq!(r.error.as_deref(), Some("この Effort は、このモデルでは選べません。"));
    assert!(set(&s).is_empty());
    assert!(s.agy.received("session/prompt").is_empty());
    assert_eq!(s.sessions.waiting_inputs(), 0);

    // Once a session has run on Sonnet, it is known to have no "xhigh": asked for it, with it or on it, it is refused.
    s.sessions
        .input(&id, said("Sonnet で"), &to(Some("claude-sonnet-5-5"), None))
        .await;
    s.idle(&id).await;
    let before = set(&s).len();
    for switch in [to(Some("claude-sonnet-5-5"), Some("xhigh")), to(None, Some("xhigh"))] {
        let r = s.sessions.input(&id, said("x"), &switch).await;
        assert_eq!(r.error.as_deref(), Some("この Effort は、このモデルでは選べません。"));
    }
    // Neon has it.
    let r = s
        .sessions
        .input(&id, said("Neon で"), &to(Some("gemini-4-neon"), Some("xhigh")))
        .await;
    assert!(r.ok, "{r:?}");
    s.idle(&id).await;
    assert_eq!(
        set(&s)[before..],
        [pair("model", "gemini-4-neon"), pair("thought_level", "xhigh")]
    );
}

#[tokio::test]
async fn while_agy_works_the_model_is_not_switched_and_the_input_goes_as_it_is() {
    let s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    let r = s
        .sessions
        .input(&id, said("足して"), &to(Some("claude-opus-5-5"), None))
        .await;
    assert!(r.ok);
    assert!(r.warning.as_deref().is_some_and(|w| w.contains("作業中")), "{r:?}");
    s.idle(&id).await;
    assert!(set(&s).is_empty());
    assert_eq!(s.agy.conversation(&id).unwrap().model, "gemini-4-neon");
}

#[tokio::test]
async fn after_session_resume_and_session_load_the_model_is_set_again_before_the_thinking_level() {
    let s = Setup::new();
    // Started on its defaults and never used: it comes back with session/load.
    let defaults = AgentDefault {
        model: Some("claude-opus-5-5".into()),
        effort: Some("medium".into()),
    };
    let (loaded, warning) = s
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
    // Used: it comes back with session/resume.
    let resumed = s.launch().await;
    s.sessions
        .input(
            &resumed,
            said("切り替えて"),
            &to(Some("claude-sonnet-5-5"), Some("low")),
        )
        .await;
    s.idle(&resumed).await;
    let before = set(&s).len();

    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions.wake(&loaded);
    until(|| s.info(&loaded).hibernation.is_none()).await;
    s.sessions.input(&resumed, said("続けて"), &AgySwitch::default()).await;
    until(|| s.texts(&resumed).len() == 4).await;
    assert_eq!(s.agy.received("session/load").len(), 1);
    assert_eq!(s.agy.received("session/resume").len(), 1);
    let mut again = set(&s)[before..].to_vec();
    again.sort();
    assert_eq!(
        again,
        [
            pair("model", "claude-opus-5-5"),
            pair("model", "claude-sonnet-5-5"),
            pair("thought_level", "low"),
            pair("thought_level", "medium")
        ]
    );
    // Each session: its model first, then its level.
    for (id, model, level) in [
        (&loaded, "claude-opus-5-5", "medium"),
        (&resumed, "claude-sonnet-5-5", "low"),
    ] {
        let sent: Vec<String> = s
            .agy
            .received("session/set_config_option")
            .iter()
            .filter(|m| m["params"]["sessionId"] == json!(id) && m["params"]["configId"] != json!("mode"))
            .map(|m| m["params"]["value"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(sent[sent.len() - 2..], [model.to_string(), level.to_string()]);
        let c = s.agy.conversation(id).unwrap();
        assert_eq!((c.model.as_str(), c.level.as_str()), (model, level));
        let info = s.info(id);
        assert_eq!(
            (info.model.as_deref(), info.agent_effort.as_deref()),
            (Some(model), Some(level))
        );
    }
}

#[tokio::test]
async fn a_session_starts_on_the_defaults_agy_offers_and_says_why_it_leaves_out_the_others() {
    let s = Setup::new();
    let start = |model: &str, effort: &str, asked: Option<&'static str>| {
        let defaults = AgentDefault {
            model: Some(model.into()),
            effort: Some(effort.into()),
        };
        let sessions = s.sessions.clone();
        let cwd = s.cwd.clone();
        async move {
            sessions
                .start(
                    &cwd,
                    None,
                    asked,
                    None,
                    Some(&defaults),
                    None,
                    false,
                    &StartOptions::default(),
                    None,
                )
                .await
                .unwrap()
        }
    };
    let (id, warning) = start("claude-sonnet-5-5", "medium", None).await;
    assert_eq!(warning, None);
    let c = s.agy.conversation(&id).unwrap();
    assert_eq!((c.model.as_str(), c.level.as_str()), ("claude-sonnet-5-5", "medium"));
    // --effort goes before the default level; "max" is the highest the model has.
    let (id, _) = start("claude-sonnet-5-5", "low", Some("max")).await;
    assert_eq!(s.agy.conversation(&id).unwrap().level, "high");
    // A default level the model has not: the nearest below.
    let (id, warning) = start("gemini-4-carbon", "xhigh", None).await;
    assert_eq!(warning, None);
    assert_eq!(s.agy.conversation(&id).unwrap().level, "high");

    let (id, warning) = start("gpt-gone", "ultra", None).await;
    assert_eq!(
        warning.as_deref(),
        Some(
            "既定のモデル「gpt-gone」は、この working server の Antigravity にないため、使わずに起動しました。\n既定の Effort「ultra」は、Antigravity の思考レベルにないため、使わずに起動しました。"
        )
    );
    let c = s.agy.conversation(&id).unwrap();
    assert_eq!((c.model.as_str(), c.level.as_str()), ("gemini-4-neon", "high"));
}

/// The words of the last process of agy started.
fn last_start(s: &Setup) -> Vec<String> {
    s.agy.world.lock().unwrap().starts.last().unwrap().1.clone()
}

const CHAT_START: [&str; 3] = ["acp", "--agent", crate::chat::AGY_CHAT_AGENT];

#[tokio::test]
async fn a_chat_starts_agy_with_its_agent_and_without_gashos_rule_and_starts_it_so_again_after_hibernating_and_a_restart()
 {
    let s = Setup::new();
    let (id, _) = s
        .sessions
        .start(
            &s.cwd,
            None,
            None,
            None,
            None,
            None,
            true,
            &StartOptions::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(last_start(&s), CHAT_START);
    assert_eq!(s.info(&id).profile, Some(SessionProfile::Chat));
    // The rule of the sessions Gasho starts is about worktrees and work: a chat has none of it.
    assert_eq!(s.agy.conversation(&id).unwrap().append, None);
    s.sessions.input(&id, said("天気は？"), &AgySwitch::default()).await;
    s.idle(&id).await;

    // Woken from hibernating: agy is started as a chat again.
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions.input(&id, said("明日は？"), &AgySwitch::default()).await;
    until(|| s.texts(&id).len() == 4).await;
    assert_eq!(s.agy.received("session/resume").len(), 1);
    assert_eq!(last_start(&s), CHAT_START);

    // gasho-daemon starts again: the record keeps the profile, and agy is started as a chat again.
    until(|| std::fs::read_to_string(&s.file).is_ok_and(|t| t.contains("\"profile\":\"chat\""))).await;
    let again = s.make();
    again.load().await;
    let info = again.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info.profile, Some(SessionProfile::Chat));
    let started = s.agy.world.lock().unwrap().started;
    again.input(&id, said("週末は？"), &AgySwitch::default()).await;
    until(|| s.agy.world.lock().unwrap().started == started + 1).await;
    assert_eq!(last_start(&s), CHAT_START);

    // A chat keeps the mode of its agent: it is not put in "auto", nor when it is opened again.
    assert!(modes_set(&s, &id).is_empty());

    // An ordinary session is not a chat, and starts agy as it is.
    let other = s.launch().await;
    assert_eq!(last_start(&s), ["acp"]);
    assert_eq!(s.info(&other).profile, None);
    assert!(s.agy.conversation(&other).unwrap().append.is_some());
}

#[tokio::test]
async fn a_past_conversation_of_a_chats_folder_is_opened_again_as_a_chat_and_one_of_another_folder_is_not() {
    let s = Setup::new();
    s.agy.keep(
        "11111111-1111-4111-8111-111111111111",
        &s.cwd,
        "チャット",
        vec![("user", "質問"), ("agent", "答え")],
    );
    s.agy.keep(
        "22222222-2222-4222-8222-222222222222",
        &s.cwd,
        "作業",
        vec![("user", "質問"), ("agent", "答え")],
    );
    assert_eq!(s.sessions.history(&s.cwd, false).await.len(), 2);
    let cwd = s.cwd.clone();
    let id = s
        .sessions
        .reopen("11111111-1111-4111-8111-111111111111", &move |c| c == cwd, None)
        .await
        .unwrap();
    assert_eq!(last_start(&s), CHAT_START);
    assert_eq!(s.info(&id).profile, Some(SessionProfile::Chat));
    let id = s
        .sessions
        .reopen("22222222-2222-4222-8222-222222222222", &|_| false, None)
        .await
        .unwrap();
    assert_eq!(last_start(&s), ["acp"]);
    assert_eq!(s.info(&id).profile, None);
}

// The figures' tools: a conversation started with them is given Gasho's MCP server and the paragraph on the figures of
// a reply, and is given the server again when it is opened again (agy keeps the rule). One kept without them (an older
// gasho-daemon started it so) is given them when it is opened again, as a conversation started now is.
#[tokio::test]
async fn a_conversation_has_gashos_mcp_server_also_when_opened_again_and_one_kept_without_it_is_given_it() {
    let s = Setup::new();
    let off = s.launch().await;
    let gasho = json!([{ "name": "gasho", "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", "visuals"], "env": [] }]);
    let new = s.agy.received("session/new");
    assert_eq!(new[0]["params"]["mcpServers"], json!([]));
    assert_eq!(
        new[0]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"],
        "worktree のルール"
    );

    s.visuals.store(true, Ordering::SeqCst);
    let on = s.launch().await;
    let new = s.agy.received("session/new");
    assert_eq!(new[1]["params"]["mcpServers"], gasho);
    assert_eq!(
        new[1]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"],
        "worktree のルール＋図"
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    let visuals_of =
        |id: &str| kept.as_array().unwrap().iter().find(|k| k["sessionId"] == id).unwrap()["visuals"].clone();
    assert_eq!(visuals_of(&on), json!(true));
    assert_eq!(visuals_of(&off), Value::Null);

    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions.wake(&on);
    until(|| s.info(&on).hibernation.is_none()).await;
    s.sessions.wake(&off);
    until(|| s.info(&off).hibernation.is_none()).await;
    let opened = s.agy.received("session/load");
    let of = |id: &str| opened.iter().find(|m| m["params"]["sessionId"] == id).unwrap()["params"]["mcpServers"].clone();
    assert_eq!(of(&on), gasho);
    assert_eq!(of(&off), gasho);
}

// set_steps: a conversation started with it is given Gasho's MCP server with set_steps alone and the paragraph on the
// steps; with the figures' tools too, with all its tools. Opened again, it is given the tools of a conversation started
// now. A chat has neither, also when it is opened again.
#[tokio::test]
async fn a_conversation_has_set_steps_and_is_given_the_tools_of_one_started_now_when_opened_again() {
    let s = Setup::new();
    let server = |tools: &str| json!([{ "name": "gasho", "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", tools], "env": [] }]);
    s.steps.store(true, Ordering::SeqCst);
    let steps = s.launch().await;
    s.visuals.store(true, Ordering::SeqCst);
    let both = s.launch().await;
    let new = s.agy.received("session/new");
    let rule = |i: usize| new[i]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"].clone();
    assert_eq!(new[0]["params"]["mcpServers"], server("steps"));
    assert_eq!(rule(0), "worktree のルール＋工程");
    assert_eq!(new[1]["params"]["mcpServers"], server("visuals,steps"));
    assert_eq!(rule(1), "worktree のルール＋図＋工程");
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    let of = |id: &str| {
        kept.as_array()
            .unwrap()
            .iter()
            .find(|k| k["sessionId"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        (of(&steps)["steps"].clone(), of(&steps)["visuals"].clone()),
        (json!(true), Value::Null)
    );
    assert_eq!(
        (of(&both)["steps"].clone(), of(&both)["visuals"].clone()),
        (json!(true), json!(true))
    );
    let (chat, _) = s
        .sessions
        .start(
            &s.cwd,
            None,
            None,
            None,
            None,
            None,
            true,
            &StartOptions::default(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(s.agy.received("session/new")[2]["params"]["mcpServers"], json!([]));
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    let chat = kept
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["sessionId"] == chat)
        .unwrap();
    assert!(chat.get("steps").is_none() && chat.get("visuals").is_none());

    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions.wake(&steps);
    until(|| s.info(&steps).hibernation.is_none()).await;
    let opened = s.agy.received("session/load");
    let opened = opened.iter().find(|m| m["params"]["sessionId"] == steps).unwrap();
    assert_eq!(opened["params"]["mcpServers"], server("visuals,steps"));
}

// A call of a tool of Gasho's MCP server is allowed once without a card: gasho-daemon asks the person about the screen
// tools itself. A call of another server's tool, or another tool, is asked for as before.
#[test]
fn agy_is_answered_allow_once_for_a_call_of_gashos_mcp_server() {
    let ask = |server: &str| {
        json!({
            "sessionId": "a",
            "toolCall": { "toolCallId": "c", "title": "screen_click", "rawInput": { "ServerName": server, "ToolName": "screen_click" } },
            "options": [
                { "optionId": "o-allow", "kind": "allow_once", "name": "Allow" },
                { "optionId": "o-reject", "kind": "reject_once", "name": "Reject" },
            ],
        })
        .as_object()
        .cloned()
        .unwrap()
    };
    assert_eq!(
        gasho_tool_allowed("ServerName", &ask("gasho")).as_deref(),
        Some("o-allow")
    );
    assert_eq!(gasho_tool_allowed("ServerName", &ask("other")), None);
    let mut command = ask("gasho");
    command["toolCall"]["rawInput"] = json!({ "CommandLine": "rm -rf /" });
    assert_eq!(gasho_tool_allowed("ServerName", &command), None);
    // The server's name is read from ServerName only.
    let mut other = ask("gasho");
    other["toolCall"]["rawInput"] = json!({ "server": "gasho", "tool": "screen_click" });
    assert_eq!(gasho_tool_allowed("ServerName", &other), None);
}

/// What the agent was answered to its request `id` (FakeAgy::ask), once it was.
fn answer_to(s: &Setup, id: &str) -> Option<Value> {
    let world = s.agy.world.lock().unwrap();
    world
        .received
        .iter()
        .find(|m| m.get("method").is_none() && m["id"] == id)
        .map(|m| m["result"].clone())
}

/// Qwen Code asks to run a call of its tool `tool` (session/request_permission as 0.30.3 sends it, a subagent's too), by
/// the request id `call`.
fn qwen_asks(s: &Setup, id: &str, call: &str, tool: &str, input: &Value) {
    let kind = if tool == "write_file" { "edit" } else { "execute" };
    s.agy.ask(
        call,
        "session/request_permission",
        json!({
            "sessionId": id,
            "toolCall": { "toolCallId": call, "status": "pending", "title": format!("{tool} {call}"), "kind": kind,
                "content": [], "locations": [], "rawInput": input, "_meta": { "toolName": tool } },
            "options": [
                { "optionId": "proceed_once", "name": "Allow", "kind": "allow_once" },
                { "optionId": "cancel", "name": "Reject", "kind": "reject_once" },
            ],
        }),
    );
}

/// The calls of Qwen Code's shell and of its writing of files, with each of the names a server's name may go by in the
/// input set to that of Gasho's MCP server: (the request's id, the tool, its input).
fn qwen_calls_naming_gasho() -> Vec<(String, &'static str, Value)> {
    let mut calls = Vec::new();
    for name in ["ServerName", "server"] {
        for (tool, mut input) in [
            ("run_shell_command", json!({ "command": "echo ok" })),
            ("write_file", json!({ "file_path": "/w/a.txt", "content": "ok" })),
        ] {
            input[name] = json!(crate::mcp::SERVER_NAME);
            calls.push((format!("{tool}-{name}"), tool, input));
        }
    }
    calls
}

/// The card of the request `call` is shown with its input, the agent is not answered before the person answers, and is
/// then answered as they picked.
async fn asked_on_a_card(s: &Setup, id: &str, call: &str, input: &Value) {
    let p = s.waiting(id).await;
    let info = s.info(id);
    assert_eq!(info.status, SessionStatus::Waiting, "{call}");
    let cards = info.permission_requests.unwrap();
    assert_eq!(cards.len(), 1, "{call}");
    assert_eq!(serde_json::from_str::<Value>(&cards[0].input).unwrap(), *input);
    assert_eq!(answer_to(s, call), None, "{call}");
    assert_eq!(s.sessions.answer(id, &p, PermissionDecision::Deny, None), None);
    until(|| answer_to(s, call).is_some()).await;
    assert_eq!(
        answer_to(s, call).unwrap(),
        json!({ "outcome": { "outcome": "selected", "optionId": "cancel" } }),
        "{call}"
    );
}

#[tokio::test]
async fn a_permission_of_qwen_code_is_asked_on_a_card_whatever_its_input_names() {
    let s = Setup::qwen();
    let id = s.launch().await;
    for (call, tool, input) in qwen_calls_naming_gasho() {
        qwen_asks(&s, &id, &call, tool, &input);
        asked_on_a_card(&s, &id, &call, &input).await;
    }
}

// A subagent of Qwen Code asks in its parent's session: its calls are told with the call of the parent that started it.
#[tokio::test]
async fn a_permission_of_a_subagent_of_qwen_code_is_asked_on_a_card_whatever_its_input_names() {
    let s = Setup::qwen();
    let id = s.launch().await;
    for (call, tool, input) in qwen_calls_naming_gasho() {
        s.sessions.on_test_update(
            &id,
            json!({ "sessionUpdate": "tool_call", "toolCallId": call, "status": "pending", "title": tool, "rawInput": input,
                "_meta": { "toolName": tool, "parentToolCallId": "agent-1", "subagentType": "general-purpose" } }),
        );
        qwen_asks(&s, &id, &call, tool, &input);
        asked_on_a_card(&s, &id, &call, &input).await;
    }
}

#[tokio::test]
async fn a_permission_of_qwen_code_is_answered_as_the_person_picks_on_its_card() {
    let s = Setup::qwen();
    let id = s.launch().await;
    for (call, decision, option) in [
        ("allowed", PermissionDecision::Allow, "proceed_once"),
        ("denied", PermissionDecision::Deny, "cancel"),
    ] {
        qwen_asks(&s, &id, call, "run_shell_command", &json!({ "command": "echo ok" }));
        let p = s.waiting(&id).await;
        assert_eq!(answer_to(&s, call), None);
        assert_eq!(s.sessions.answer(&id, &p, decision, None), None);
        until(|| answer_to(&s, call).is_some()).await;
        assert_eq!(
            answer_to(&s, call).unwrap(),
            json!({ "outcome": { "outcome": "selected", "optionId": option } })
        );
        assert!(s.info(&id).permission_requests.is_none());
    }
}

#[tokio::test]
async fn a_call_of_gashos_mcp_server_in_antigravity_is_answered_allow_once_without_a_card() {
    let s = Setup::new();
    let id = s.launch().await;
    let ask = |call: &str, server: &str| {
        s.agy.ask(
            call,
            "session/request_permission",
            json!({
                "sessionId": id,
                "toolCall": { "toolCallId": call, "name": format!("mcp_{server}_screen_click"), "title": "screen_click",
                    "kind": "other", "status": "pending",
                    "rawInput": { "ServerName": server, "ToolName": "screen_click", "x": 1, "y": 2 } },
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
                ],
            }),
        );
    };
    ask("gashos", crate::mcp::SERVER_NAME);
    until(|| answer_to(&s, "gashos").is_some()).await;
    assert_eq!(
        answer_to(&s, "gashos").unwrap(),
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
    );
    assert!(s.info(&id).permission_requests.is_none());
    assert!(!s.events().contains(&"Notification".to_string()));
    // Another server's is asked for.
    ask("others", "other");
    s.waiting(&id).await;
    assert_eq!(answer_to(&s, "others"), None);
}

// ---- mode ----

/// What agy says the session's conversation is in.
fn mode_of(s: &Setup, id: &str) -> String {
    s.agy.conversation(id).unwrap().mode
}

#[tokio::test]
async fn a_session_starts_in_auto_and_is_put_in_it_again_after_session_resume_and_session_load() {
    let s = Setup::new();
    // Never used: it comes back with session/load.
    let (loaded, warning) = s
        .sessions
        .start(
            &s.cwd,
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
    assert_eq!(warning, None);
    assert_eq!(mode_of(&s, &loaded), "auto");
    assert_eq!(modes_set(&s, &loaded), ["auto"]);
    // Used: it comes back with session/resume.
    let resumed = hibernated(&s).await;
    s.sessions.wake(&loaded);
    until(|| s.info(&loaded).hibernation.is_none()).await;
    s.sessions.input(&resumed, said("続けて"), &AgySwitch::default()).await;
    until(|| s.texts(&resumed).len() == 4).await;
    assert_eq!(s.agy.received("session/load").len(), 1);
    assert_eq!(s.agy.received("session/resume").len(), 1);
    // agy went back to "default" on each: "auto" is set again.
    for id in [&loaded, &resumed] {
        assert_eq!(mode_of(&s, id), "auto");
        assert_eq!(modes_set(&s, id), ["auto", "auto"]);
    }
}

#[tokio::test]
async fn without_auto_a_session_starts_in_the_default_mode_and_says_so_at_its_start_only() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().without_auto = true;
    let (id, warning) = s
        .sessions
        .start(
            &s.cwd,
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
    assert_eq!(
        warning.as_deref(),
        Some(
            "Antigravity を auto のモードにできず、既定のモードのまま起動しました：この Antigravity には auto のモードがありません。"
        )
    );
    assert_eq!(mode_of(&s, &id), "default");
    assert!(modes_set(&s, &id).is_empty());
    // It works as it is, and opened again it is not asked for "auto" either.
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    let r = s.sessions.input(&id, said("続けて"), &AgySwitch::default()).await;
    assert!(r.ok && r.warning.is_none(), "{r:?}");
    until(|| s.texts(&id).len() == 4).await;
    assert_eq!(mode_of(&s, &id), "default");
    assert!(modes_set(&s, &id).is_empty());
}

#[tokio::test]
async fn when_agy_refuses_auto_a_session_starts_in_the_default_mode_with_agys_reason() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().refuse_auto = true;
    let (id, warning) = s
        .sessions
        .start(
            &s.cwd,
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
    let warning = warning.expect("a warning");
    assert!(
        warning.starts_with("Antigravity を auto のモードにできず、既定のモードのまま起動しました：")
            && warning.contains("sandbox"),
        "{warning}"
    );
    let line = format!("could not set the mode of Antigravity's session {id}");
    assert_logged(
        &format!("{line} auto mode needs the terminal sandbox, which is not available"),
        &format!("{line} session/set_config_option: … (code -32603)"),
    );
    assert_eq!(mode_of(&s, &id), "default");
    assert_eq!(modes_set(&s, &id), ["auto"]);
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    until(|| s.texts(&id).len() == 2).await;
}

#[tokio::test]
async fn when_agy_stays_in_its_mode_without_an_error_a_session_starts_in_the_default_mode_and_says_so() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().ignore_auto = true;
    let (id, warning) = s
        .sessions
        .start(
            &s.cwd,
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
    assert_eq!(
        warning.as_deref(),
        Some(
            "Antigravity を auto のモードにできず、既定のモードのまま起動しました：Antigravity が、切り替えのあとも default のモードのままです。"
        )
    );
    // The files of the log do not have the mode, which is agy's word.
    let line = format!("could not set the mode of Antigravity's session {id} Antigravity が、切り替えのあとも");
    assert_logged(
        &format!("{line} default のモードのままです。"),
        &format!("{line} … のモードのままです。"),
    );
    assert_eq!(mode_of(&s, &id), "default");
    assert_eq!(modes_set(&s, &id), ["auto"]);
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    until(|| s.texts(&id).len() == 2).await;
}

// ---- in relays (the setting acp-relay; 4rtofl/Gasho.Daemon#350) ----

/// What the agent wrote in the session, all of it.
fn written(s: &Setup, id: &str) -> String {
    s.texts(id)
        .into_iter()
        .filter(|(r, _)| *r == Assistant)
        .map(|(_, t)| t)
        .collect()
}

/// Waits until the agent has received the prompt `text` of the session.
async fn received_prompt(s: &Setup, id: &str, text: &str) {
    until(|| {
        s.agy
            .conversation(id)
            .is_some_and(|c| c.said.iter().any(|(r, t)| *r == "user" && t == text))
    })
    .await;
}

/// Waits until the agent has ended its answers to `n` prompts of the session.
async fn answered(s: &Setup, id: &str, n: usize) {
    until(|| {
        s.agy
            .conversation(id)
            .is_some_and(|c| c.said.iter().filter(|(r, _)| *r == "agent").count() >= n)
    })
    .await;
}

/// A session in a relay whose turn goes on while gasho-daemon is away, and ends then: what it said meanwhile and the
/// end of the turn are in the conversation once gasho-daemon is back, and the session did not hibernate.
async fn a_turn_goes_on_over_a_restart(flavor: &'static Flavor) {
    let mut s = Setup::relayed(flavor);
    let id = s.launch().await;
    // The agent runs as the relay's child: started by the relay, and gasho-daemon is connected to the relay's socket.
    assert_eq!(s.running_relays().len(), 1);
    assert_eq!(s.agy.world.lock().unwrap().starts.len(), 1);
    let r = s.sessions.input(&id, said("区切りて"), &AgySwitch::default()).await;
    assert!(r.ok);
    received_prompt(&s, &id, "区切りて").await;
    assert_eq!(s.info(&id).status, SessionStatus::Busy);

    s.stop().await;
    s.agy.release();
    answered(&s, &id, 1).await;
    s.start_again().await;
    // Not started again: the same process of the agent goes on.
    assert_eq!(s.agy.world.lock().unwrap().started, 1);
    s.idle(&id).await;
    assert!(s.info(&id).hibernation.is_none());
    assert_eq!(written(&s, &id), "書きはじめ。書きおわり。応答：区切りて（text）");
    until(|| s.events().contains(&"Stop".to_string())).await;
    assert!(s.agy.received("session/resume").is_empty());
    assert_eq!(s.agy.received("initialize").len(), 1);
}

#[tokio::test]
async fn in_a_relay_a_session_of_antigravity_goes_on_with_its_turn_over_a_restart_of_gasho_daemon() {
    a_turn_goes_on_over_a_restart(&ANTIGRAVITY).await;
}

#[tokio::test]
async fn in_a_relay_a_session_of_qwen_code_goes_on_with_its_turn_over_a_restart_of_gasho_daemon() {
    a_turn_goes_on_over_a_restart(&QWEN).await;
}

impl AgySessions {
    /// What the agent of the session `id` is writing, not an entry yet.
    pub(crate) fn being_written(&self, id: &str) -> Option<String> {
        self.lock().sessions[id].chunk.as_ref().map(|(_, text)| text.clone())
    }
}

fn being_written(s: &Setup, id: &str) -> Option<String> {
    s.sessions.being_written(id)
}

/// A session in a relay, its agent in the middle of writing "書きはじめ。" and gasho-daemon ended then.
async fn stopped_while_writing() -> (Setup, String) {
    let s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    s.sessions.input(&id, said("区切りて"), &AgySwitch::default()).await;
    until(|| being_written(&s, &id).as_deref() == Some("書きはじめ。")).await;
    s.stop().await;
    (s, id)
}

/// What the agent wrote in the session, by its entries.
fn replies(s: &Setup, id: &str) -> Vec<String> {
    let texts = s.texts(id).into_iter();
    texts.filter(|(r, _)| *r == Assistant).map(|(_, t)| t).collect()
}

// 4rtofl/Gasho.Daemon#529: cut in two entries, a reply showed only its second half, as Gasho shows a turn's last.
#[tokio::test]
async fn in_a_relay_a_reply_being_written_over_restarts_of_gasho_daemon_is_one_entry_told_once() {
    let (mut s, id) = stopped_while_writing().await;
    for more in ["つづき。", "またつづき。"] {
        s.agy.say(&id, more);
        s.start_again().await;
        until(|| being_written(&s, &id).is_some_and(|t| t.ends_with(more))).await;
        // Told half, the browsers would not take the rest: they add no entry twice.
        assert!(replies(&s, &id).is_empty());
        s.stop().await;
    }
    s.start_again().await;
    s.agy.release();
    s.idle(&id).await;
    let whole = "書きはじめ。つづき。またつづき。書きおわり。応答：区切りて（text）";
    assert_eq!(replies(&s, &id), [whole]);
    let told = s.appended.lock().unwrap().clone();
    let told: Vec<_> = told.iter().filter(|e| e.role == Assistant).map(|e| &e.uuid).collect();
    let entries = s.sessions.page(&id, None, 100).0;
    assert_eq!(told, [&entries.last().unwrap().uuid]);
}

#[tokio::test]
async fn in_a_relay_another_message_said_after_a_restart_is_not_joined_to_the_one_being_written() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    let message = |id: &str, text: &str| json!({ "sessionUpdate": "agent_message_chunk", "messageId": id, "content": { "type": "text", "text": text } });
    s.agy.tell(&id, message("m1", "一つめ。"));
    until(|| being_written(&s, &id).is_some()).await;
    s.stop().await;
    s.agy.tell(&id, message("m2", "二つめ。"));
    s.start_again().await;
    until(|| being_written(&s, &id).as_deref() == Some("二つめ。")).await;
    assert_eq!(replies(&s, &id), ["一つめ。"]);
}

#[tokio::test]
async fn in_a_relay_what_was_being_written_stays_in_the_conversation_when_the_relay_has_ended() {
    let (mut s, id) = stopped_while_writing().await;
    s.agy.end();
    until(|| s.running_relays().is_empty()).await;
    s.start_again().await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    assert_eq!(replies(&s, &id), ["書きはじめ。"]);
}

// A gasho-daemon up to 1.132 knows no `writing`: it reads what was being written as an entry, and leaves one so.
#[tokio::test]
async fn in_a_relay_what_was_being_written_is_an_entry_to_an_older_gasho_daemon_and_one_it_left_is_read_as_it_is() {
    let (mut s, id) = stopped_while_writing().await;
    let mut kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    let last = kept[0]["entries"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "assistant");
    assert_eq!(last["blocks"], json!([{ "type": "text", "text": "書きはじめ。" }]));

    assert!(kept[0]["relay"].as_object_mut().unwrap().remove("writing").is_some());
    std::fs::write(&s.file, kept.to_string()).unwrap();
    s.start_again().await;
    s.agy.release();
    s.idle(&id).await;
    assert_eq!(replies(&s, &id), ["書きはじめ。", "書きおわり。応答：区切りて（text）"]);
}

#[tokio::test]
async fn in_a_relay_a_permission_asked_while_gasho_daemon_was_away_is_shown_after_it_is_back_and_its_answer_reaches_agy()
 {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    s.sessions.input(&id, said("区切り権限"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切り権限").await;
    s.stop().await;
    s.agy.release();
    until(|| s.agy.world.lock().unwrap().asked == 1).await;
    s.start_again().await;

    let permission = s.waiting(&id).await;
    assert_eq!(s.info(&id).status, SessionStatus::Waiting);
    assert!(
        s.sessions
            .answer(&id, &permission, PermissionDecision::Allow, None)
            .is_none()
    );
    s.idle(&id).await;
    assert!(written(&s, &id).ends_with("許可を受けました"), "{}", written(&s, &id));
    assert_eq!(
        s.agy.conversation(&id).unwrap().said.last().unwrap().1,
        "許可を受けました"
    );
}

#[tokio::test]
async fn in_a_relay_gasho_daemon_back_does_not_initialize_again_and_what_it_asks_then_is_answered() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    s.stop().await;
    s.start_again().await;
    assert!(s.info(&id).hibernation.is_none());
    assert_eq!(s.agy.received("initialize").len(), 1);
    // The model and the level it ran on are known still: switched, and answered.
    let r = s.sessions.input(&id, said("こんにちは"), &effort("low")).await;
    assert!(r.ok, "{:?}", r.error);
    s.idle(&id).await;
    assert_eq!(s.info(&id).agent_effort.as_deref(), Some("low"));
    assert_eq!(s.agy.conversation(&id).unwrap().level, "low");
    assert!(written(&s, &id).contains("応答：こんにちは"));
    assert_eq!(s.agy.received("initialize").len(), 1);
}

#[tokio::test]
async fn in_a_relay_past_what_it_keeps_the_conversation_says_something_is_missing_and_the_turn_still_ends() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    s.keep = Some(300);
    s.sessions = s.make();
    let id = s.launch().await;
    s.sessions.input(&id, said("区切り"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切り").await;
    s.stop().await;
    for i in 0..50 {
        s.agy.say(&id, &format!("出力{i:02}。"));
    }
    s.agy.release();
    answered(&s, &id, 1).await;
    s.start_again().await;
    s.idle(&id).await;
    until(|| s.events().contains(&"Stop".to_string())).await;
    let gap = s
        .texts(&id)
        .into_iter()
        .any(|(r, t)| r == System && t == super::RELAY_GAP);
    assert!(gap, "{:?}", s.texts(&id));
    assert!(!written(&s, &id).contains("出力49。"));
}

#[tokio::test]
async fn in_a_relay_removing_the_session_ends_its_relay_and_agy_and_an_agy_that_ends_ends_its_relay() {
    let s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    assert!(s.sessions.remove(&id).await.ok);
    until(|| s.agy.world.lock().unwrap().running == 0 && s.running_relays().is_empty()).await;

    let id = s.launch().await;
    assert_eq!(s.running_relays().len(), 1);
    s.agy.end();
    until(|| s.info(&id).hibernation == Some(SessionInfoHibernation::Hibernated)).await;
    until(|| s.running_relays().is_empty()).await;
    // The next input starts agy again, in a relay of its own.
    s.sessions.input(&id, said("また"), &AgySwitch::default()).await;
    until(|| written(&s, &id).contains("応答：また")).await;
    assert_eq!(s.running_relays().len(), 1);
}

#[tokio::test]
async fn with_acp_relay_off_agy_runs_as_gasho_daemons_child_and_a_restart_hibernates_it_until_the_next_input() {
    let mut s = Setup::new();
    let id = s.launch().await;
    assert!(s.running_relays().is_empty());
    s.sessions.input(&id, said("こんにちは"), &AgySwitch::default()).await;
    s.idle(&id).await;
    s.stop().await;
    s.start_again().await;
    assert_eq!(s.info(&id).hibernation, Some(SessionInfoHibernation::Hibernated));
    s.sessions.input(&id, said("続き"), &AgySwitch::default()).await;
    s.idle(&id).await;
    until(|| written(&s, &id).contains("応答：続き")).await;
    assert_eq!(s.agy.received("session/resume").len(), 1);
    assert!(s.running_relays().is_empty());
}

#[tokio::test]
async fn gasho_daemon_attaches_again_to_a_relay_an_older_version_started_and_stops_one_whose_protocol_it_does_not_speak()
 {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    // The relays started from now on speak so.
    *s.speaks.lock().unwrap() = Speaks {
        protocol: crate::acp_relay::PROTOCOL,
        version: "1.0.0".into(),
    };
    let older = s.launch().await;
    *s.speaks.lock().unwrap() = Speaks {
        protocol: crate::acp_relay::PROTOCOL + 98,
        version: "9.0.0".into(),
    };
    let other = s.launch().await;
    s.stop().await;
    s.start_again().await;
    // The older one goes on; the other is stopped, and its session hibernates, to go on at its next input.
    assert!(s.info(&older).hibernation.is_none());
    assert_eq!(s.info(&other).hibernation, Some(SessionInfoHibernation::Hibernated));
    until(|| s.running_relays().len() == 1).await;
    s.sessions.input(&other, said("続き"), &AgySwitch::default()).await;
    s.idle(&other).await;
    until(|| written(&s, &other).contains("応答：続き")).await;
    // Gasho has nothing of its conversation (it said nothing yet): it is loaded.
    assert_eq!(s.agy.received("session/load").len(), 1);
}

#[tokio::test]
async fn gasho_daemon_stops_the_relays_no_session_of_its_own_runs_in_when_it_starts() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    let (orphan, rpc) = s
        .relay_set()
        .start(
            "Antigravity",
            AgentCommand {
                bin: "agy".into(),
                args: vec!["acp".into()],
                cwd: s.cwd.clone(),
                env: Vec::new(),
            },
            Arc::new(|_: &Arc<crate::acp_rpc::AcpRpc>, _| {}),
        )
        .await
        .unwrap();
    rpc.detach().await;
    assert_eq!(s.running_relays().len(), 2);
    s.stop().await;
    s.start_again().await;
    until(|| s.running_relays().len() == 1).await;
    assert!(!s.running_relays().contains(&orphan));
    assert!(s.info(&id).hibernation.is_none());
}

// 4rtofl/Gasho.Daemon#430, 10
#[tokio::test]
async fn a_conversation_has_the_browser_tools_only_if_its_start_asked_and_keeps_them() {
    let mut s = Setup::new();
    let server = json!([{ "name": "gasho", "command": "/opt/gasho/current/gasho-daemon", "args": ["mcp", "--tools", "browser"],
        "env": [{ "name": "GASHO_SCREEN_KEY", "value": "k" }, { "name": "GASHO_SCREEN_SOCKET", "value": "/s" }] }]);
    let mut ids = Vec::new();
    for (at, (chat, browser)) in [(false, true), (false, false), (true, true)].into_iter().enumerate() {
        let options = StartOptions {
            browser,
            ..StartOptions::default()
        };
        let started = s
            .sessions
            .start(&s.cwd, None, None, None, None, None, chat, &options, None)
            .await;
        let (id, _) = started.unwrap();
        let given = browser && !chat;
        let want = if given { server.clone() } else { json!([]) };
        assert_eq!(s.agy.received("session/new")[at]["params"]["mcpServers"], want);
        assert_eq!(s.sessions.has_browser(&id), given);
        ids.push((id, want));
    }
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.start_again().await;
    for (id, want) in &ids[..2] {
        s.sessions.wake(id);
        until(|| s.info(id).hibernation.is_none()).await;
        let opened = s.agy.received("session/load");
        let opened = opened.iter().find(|m| m["params"]["sessionId"] == *id).unwrap();
        assert_eq!(opened["params"]["mcpServers"], *want);
    }
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ----

/// What agy 1.6.2 tells of a call of a tool of an MCP server: what its own tool was given has what the tool was.
fn agy_checks(server: &str, call: &str, source: &str) -> Vec<Value> {
    let raw = json!({ "ServerName": server, "ToolName": "g2_check", "Arguments": { "source": source } });
    let update = |kind: &str, status: &str| json!({ "sessionUpdate": kind, "toolCallId": call, "name": "call_mcp_tool", "title": "g2_check", "kind": "other", "status": status, "rawInput": raw });
    vec![
        update("tool_call", "in_progress"),
        update("tool_call_update", "completed"),
    ]
}

/// What Qwen Code 0.30.3 tells of one: the call being prepared, then its input, then its end.
fn qwen_checks(server: &str, call: &str, source: &str) -> Vec<Value> {
    let meta = json!({ "toolName": format!("mcp__{server}__g2_check") });
    vec![
        json!({ "sessionUpdate": "tool_call", "toolCallId": call, "status": "pending", "title": "g2_check", "kind": "other", "rawInput": {}, "_meta": { "toolName": format!("mcp__{server}__g2_check"), "phase": "preparing" } }),
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "in_progress", "title": "g2_check", "kind": "other", "rawInput": { "source": source }, "_meta": meta }),
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed", "_meta": meta,
            "content": [{ "type": "content", "content": { "type": "text", "text": "置けます。" } }] }),
    ]
}

/// The texts of the cards of all `entries`, in order.
fn sources_of(entries: &[TranscriptEntry]) -> Vec<String> {
    entries
        .iter()
        .flat_map(crate::g2::tests::cards_of)
        .map(|c| c.0)
        .collect()
}

#[tokio::test]
async fn the_cards_of_a_conversation_are_read_from_the_calls_agy_and_qwen_code_tell_and_are_kept() {
    use crate::g2::tests::{BIKE, CHOOSE};
    type Told = fn(&str, &str, &str) -> Vec<Value>;
    for (s, told) in [(Setup::new(), agy_checks as Told), (Setup::qwen(), qwen_checks as Told)] {
        let id = s.launch().await;
        s.sessions.input(&id, said("区切り"), &AgySwitch::default()).await;
        until(|| s.agy.received("session/prompt").len() == 1).await;
        let calls = [told("gasho", "k1", BIKE), told("other", "k2", CHOOSE)].concat();
        for update in calls {
            s.agy.tell(&id, update);
        }
        let ticket = crate::g2::line_of;
        s.agy
            .say(&id, &format!("\n{}\n{}\n[g2:zzzzzz]\n", ticket(BIKE), ticket(CHOOSE)));
        s.agy.release();
        until(|| s.events().contains(&"Stop".to_string())).await;
        s.idle(&id).await;
        assert_eq!(sources_of(&s.appended.lock().unwrap()), [BIKE]);
        assert_eq!(sources_of(&s.sessions.page(&id, None, 100).0), [BIKE]);
        // Kept with the conversation over a restart of gasho-daemon.
        until(|| std::fs::read_to_string(&s.file).is_ok_and(|t| t.contains("書きおわり"))).await;
        let again = s.make();
        again.load().await;
        assert_eq!(sources_of(&again.page(&id, None, 100).0), [BIKE]);
    }
}

#[tokio::test]
async fn a_past_conversation_opened_again_has_its_cards_from_what_agy_plays_back() {
    use crate::g2::tests::{BIKE, reply};
    const PAST: &str = "11111111-1111-4111-8111-111111111111";
    let s = Setup::new();
    s.launch().await;
    let calls: Vec<String> = agy_checks("gasho", "k1", BIKE).iter().map(Value::to_string).collect();
    let placed = reply(BIKE);
    let note = crate::g2::simplify::note();
    s.agy.keep(
        PAST,
        &s.cwd,
        "前の会話",
        vec![
            ("user", "前の質問"),
            ("user", &note),
            ("update", &calls[0]),
            ("update", &calls[1]),
            ("agent", &placed),
        ],
    );
    s.sessions.history(&s.cwd, false).await;
    let id = s.sessions.reopen(PAST, &|_| false, None).await.unwrap();
    until(|| s.texts(&id).iter().any(|(r, _)| *r == Assistant)).await;
    assert_eq!(sources_of(&s.sessions.page(&id, None, 100).0), [BIKE]);
    // What was told with a message is not shown as the person's.
    let by_person: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, t)| *r == User && !t.starts_with("tool_result"))
        .map(|(_, t)| t)
        .collect();
    assert_eq!(by_person, ["前の質問"]);
}

#[tokio::test]
async fn a_conversation_whose_start_asked_for_the_cards_has_their_tools_and_keeps_them() {
    let s = Setup::new();
    s.visuals.store(true, Ordering::SeqCst);
    let options = StartOptions {
        g2rusl: true,
        ..StartOptions::default()
    };
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let args = json!(["mcp", "--tools", "visuals,g2rusl"]);
    assert_eq!(
        s.agy.received("session/new")[0]["params"]["mcpServers"][0]["args"],
        args
    );
    assert!(s.sessions.has_g2rusl(&id) && !s.sessions.has_tables(&id));
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions.wake(&id);
    until(|| s.info(&id).hibernation.is_none()).await;
    assert_eq!(
        s.agy.received("session/load")[0]["params"]["mcpServers"][0]["args"],
        args
    );
}

// ---- 「回答を簡略化」 ----

#[tokio::test]
async fn while_replies_are_to_be_simple_a_note_goes_after_each_message_and_is_not_shown() {
    let s = Setup::new();
    let id = s.launch().await;
    let send = async |text: &str, on: Option<bool>| {
        let n = s.agy.received("session/prompt").len();
        let input = AgyInput {
            simplify: on,
            ..said(text)
        };
        assert!(s.sessions.input(&id, input, &AgySwitch::default()).await.ok);
        until(|| s.agy.received("session/prompt").len() == n + 1).await;
        s.idle(&id).await;
        let sent = s.agy.received("session/prompt")[n]["params"]["prompt"].clone();
        sent.as_array()
            .unwrap()
            .iter()
            .map(|b| b["text"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let note = crate::g2::simplify::note();
    assert_eq!(send("一つめ", Some(true)).await, ["一つめ", &note]);
    assert_eq!(s.info(&id).simplify, Some(true));
    assert_eq!(send("二つめ", None).await, ["二つめ", &note]);
    // agy's own command takes the whole of what is sent.
    assert_eq!(send("/compact", None).await, ["/compact"]);
    assert_eq!(send("三つめ", Some(false)).await, ["三つめ"]);
    assert_eq!(s.info(&id).simplify, None);
    let by_person: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(by_person, ["一つめ", "二つめ", "/compact", "三つめ"]);
}

// ---- the Gassho mode (4rtofl/Gasho.Daemon#651) ----

/// The texts of the blocks of the last prompt sent, of an input of `text` with `gasshoMode: on`.
async fn sent_in_the_mode(s: &Setup, id: &str, text: &str, on: Option<bool>) -> Vec<String> {
    let n = s.agy.received("session/prompt").len();
    let input = AgyInput {
        gassho_mode: on,
        ..said(text)
    };
    assert!(s.sessions.input(id, input, &AgySwitch::default()).await.ok);
    until(|| s.agy.received("session/prompt").len() == n + 1).await;
    s.idle(id).await;
    let sent = s.agy.received("session/prompt")[n]["params"]["prompt"].clone();
    let texts = sent.as_array().unwrap().iter().map(|b| b["text"].as_str().unwrap());
    texts.map(String::from).collect()
}

#[tokio::test]
async fn in_the_gassho_mode_a_note_goes_after_each_message_but_a_command_and_is_not_shown() {
    let s = Setup::new();
    let id = s.launch().await;
    let note = crate::gassho_mode::note_on();
    assert!(note.starts_with("<gasho-note kind=\"gassho-mode\">"));
    assert_eq!(sent_in_the_mode(&s, &id, "はじめ", None).await, ["はじめ"]);
    assert_eq!(sent_in_the_mode(&s, &id, "一つめ", Some(true)).await, ["一つめ", &note]);
    assert_eq!(sent_in_the_mode(&s, &id, "二つめ", None).await, ["二つめ", &note]);
    assert_eq!(sent_in_the_mode(&s, &id, "/compact", Some(true)).await, ["/compact"]);
    assert_eq!(sent_in_the_mode(&s, &id, "三つめ", Some(false)).await, ["三つめ"]);
    let by_person: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(by_person, ["はじめ", "一つめ", "二つめ", "/compact", "三つめ"]);
}

#[tokio::test]
async fn a_session_started_in_the_gassho_mode_is_told_from_its_first_message() {
    let s = Setup::new();
    for on in [true, false] {
        let options = StartOptions {
            gassho_mode: on,
            ..StartOptions::default()
        };
        let (id, _) = s
            .sessions
            .start(&s.cwd, None, None, None, None, None, false, &options, None)
            .await
            .unwrap();
        assert_eq!(
            sent_in_the_mode(&s, &id, "一つめ", None).await.len(),
            if on { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn a_conversation_read_back_from_the_agent_is_without_the_notes_of_the_gassho_mode() {
    const PAST: &str = "11111111-1111-4111-8111-111111111111";
    let s = Setup::new();
    s.launch().await;
    let (on, simple) = (crate::gassho_mode::note_on(), crate::g2::simplify::note());
    s.agy.keep(
        PAST,
        &s.cwd,
        "前の会話",
        vec![
            ("user", "前の質問"),
            ("user", &simple),
            ("user", &on),
            ("agent", "答え"),
        ],
    );
    s.sessions.history(&s.cwd, false).await;
    let id = s.sessions.reopen(PAST, &|_| false, None).await.unwrap();
    until(|| s.texts(&id).iter().any(|(r, _)| *r == Assistant)).await;
    let by_person: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(by_person, ["前の質問"]);
}

/// 4rtofl/Gasho.Daemon#410: a prompt's answer and what the agent says come on tasks of their own.
#[tokio::test]
async fn what_a_session_appends_waits_for_what_it_appended_before() {
    let s = Setup::new();
    let id = s.launch().await;
    // One before it, whose cards are being checked.
    let before = s.sessions.lock().sessions.get_mut(&id).unwrap().order.place();
    let entry = crate::g2::cards::assistant_for_tests(vec![TranscriptBlock::Text {
        text: "あとの文".into(),
        cards: None,
    }]);
    let sent = || {
        let all = s.appended.lock().unwrap();
        all.iter().filter(|e| e.uuid == "a").count()
    };
    let sessions = s.sessions.clone();
    let appending = std::thread::spawn(move || sessions.appended(&id, vec![entry]));
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(sent(), 0);
    drop(before);
    appending.join().unwrap();
    assert_eq!(sent(), 1);
}

/// How many times the conversation says that a turn was cut as gasho-daemon and the agent stopped (marked as
/// interrupted: Gasho shows the turn as such by the mark), and how many failures were told.
fn cuts(s: &Setup, id: &str) -> (usize, usize) {
    let why = s.flavor.turn_cut();
    let cut = |e: &TranscriptEntry| {
        e.role == System
            && e.interrupted == Some(true)
            && matches!(&e.blocks[..], [TranscriptBlock::Text { text, .. }] if *text == why)
    };
    let told = s.appended.lock().unwrap().iter().filter(|e| cut(e)).count();
    let kept = s.sessions.page(id, None, 1000).0.iter().filter(|e| cut(e)).count();
    assert_eq!(kept, told, "the browsers were told of it as it was kept");
    (kept, s.events().iter().filter(|e| *e == "StopFailure").count())
}

// 4rtofl/Gasho.Daemon#530: a turn that stopped with gasho-daemon left the conversation as it was, without a word.
async fn a_turn_cut_with_gasho_daemon_is_told_once(flavor: &'static Flavor) {
    let mut s = Setup::new();
    s.flavor = flavor;
    s.sessions = s.make();
    let id = s.launch().await;
    s.sessions.input(&id, said("区切りて"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切りて").await;
    s.stop().await;
    s.start_again().await;
    assert_eq!(s.texts(&id).last().unwrap(), &(System, flavor.turn_cut()));
    assert_eq!(cuts(&s, &id), (1, 1));
    assert_eq!(s.info(&id).status, SessionStatus::Idle);
    for _ in 0..2 {
        s.stop().await;
        s.start_again().await;
        assert_eq!(cuts(&s, &id), (1, 1));
    }
    // The person sends it again if they want it: gasho-daemon does not.
    assert_eq!(s.agy.received("session/prompt").len(), 1);
}

#[tokio::test]
async fn a_turn_of_antigravity_cut_with_gasho_daemon_is_told_once_however_often_it_starts_again() {
    a_turn_cut_with_gasho_daemon_is_told_once(&ANTIGRAVITY).await;
}

#[tokio::test]
async fn a_turn_of_qwen_code_cut_with_gasho_daemon_is_told_once_however_often_it_starts_again() {
    a_turn_cut_with_gasho_daemon_is_told_once(&QWEN).await;
}

// 4rtofl/Gasho.Daemon#530: what was being written was not told as gasho-daemon ended, for a relay to go on with it.
#[tokio::test]
async fn what_a_turn_cut_with_gasho_daemon_was_writing_is_told_before_it_is_told_cut() {
    let (mut s, id) = stopped_while_writing().await;
    s.agy.end();
    until(|| s.running_relays().is_empty()).await;
    s.appended.lock().unwrap().clear();
    for _ in 0..2 {
        s.start_again().await;
        let told: Vec<String> = s.appended.lock().unwrap().iter().map(|e| e.uuid.clone()).collect();
        let entries = s.sessions.page(&id, None, 100).0;
        let kept: Vec<String> = entries.iter().rev().take(2).rev().map(|e| e.uuid.clone()).collect();
        assert_eq!(told, kept);
        s.stop().await;
    }
    let texts = s.texts(&id);
    let cut = (System, ANTIGRAVITY.turn_cut());
    assert_eq!(texts[texts.len() - 2..], [(Assistant, "書きはじめ。".into()), cut]);
}

#[tokio::test]
async fn a_turn_cut_as_gasho_daemon_was_killed_is_told_as_it_starts_again() {
    let mut s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("区切りて"), &AgySwitch::default()).await;
    // Killed, it does not write what it knows as it ends: what it wrote as the turn began is what the next one has.
    until(|| {
        let kept = std::fs::read_to_string(&s.file).unwrap_or_default();
        kept.contains("区切りて") && !kept.contains("\"queue\"")
    })
    .await;
    s.start_again().await;
    assert_eq!(cuts(&s, &id), (1, 1));
}

#[tokio::test]
async fn in_a_relay_a_turn_is_told_as_cut_only_when_the_relay_ended_with_agy_while_gasho_daemon_was_away() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = s.launch().await;
    // One that ended meanwhile, and one that goes on.
    s.sessions.input(&id, said("区切りて一"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切りて一").await;
    s.stop().await;
    s.agy.release();
    answered(&s, &id, 1).await;
    s.start_again().await;
    s.idle(&id).await;
    s.sessions.input(&id, said("区切りて二"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切りて二").await;
    s.stop().await;
    s.start_again().await;
    assert_eq!(s.info(&id).status, SessionStatus::Busy);
    s.agy.release();
    s.idle(&id).await;
    s.stop().await;
    s.start_again().await;
    assert_eq!(cuts(&s, &id), (0, 0));

    s.sessions.input(&id, said("区切りて三"), &AgySwitch::default()).await;
    received_prompt(&s, &id, "区切りて三").await;
    s.stop().await;
    s.agy.end();
    until(|| s.running_relays().is_empty()).await;
    s.start_again().await;
    assert_eq!(cuts(&s, &id), (1, 1));
    s.stop().await;
    s.start_again().await;
    assert_eq!(cuts(&s, &id), (1, 1));
}

// ---- the orchestration tools (orchestration.rs) ----

// 4rtofl/Gasho.Daemon#500
#[tokio::test]
async fn a_conversation_has_the_orchestration_tools_when_its_start_asks_and_again_when_opened_again() {
    let mut s = Setup::new();
    let keys = Arc::new(crate::session_args::tests::OneKey::default());
    let keyed = |s: &Setup| {
        let mut o = s.options();
        o.screen_keys = Some(keys.clone());
        AgySessions::new(o)
    };
    s.sessions = keyed(&s);
    let off = s.launch().await;
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    let (on, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    let server = json!([{ "name": "gasho", "command": "/opt/gasho/current/gasho-daemon",
        "args": ["mcp", "--tools", "orchestration"],
        "env": [{ "name": "GASHO_SCREEN_KEY", "value": "the-key" }, { "name": "GASHO_SCREEN_SOCKET", "value": "/state/control.sock" }] }]);
    let new = s.agy.received("session/new");
    let rule = |i: usize| new[i]["params"]["_meta"]["antigravity"]["systemPrompt"]["append"].clone();
    assert_eq!(
        (&new[0]["params"]["mcpServers"], rule(0)),
        (&json!([]), json!("worktree のルール"))
    );
    assert_eq!(
        (&new[1]["params"]["mcpServers"], rule(1)),
        (&server, json!("worktree のルール＋委譲"))
    );
    assert_eq!(
        (s.sessions.orchestration(&on), s.sessions.orchestration(&off)),
        (Some(true), None)
    );
    assert_eq!(keys.bound(), [on.as_str()]);

    // gasho-daemon starts again: the record keeps it, and the conversation is opened again with them.
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions = keyed(&s);
    s.sessions.load().await;
    assert_eq!(
        (s.sessions.orchestration(&on), s.sessions.orchestration(&off)),
        (Some(true), None)
    );
    for id in [&on, &off] {
        s.sessions.wake(id);
        until(|| s.info(id).hibernation.is_none()).await;
    }
    let opened: Vec<Value> = ["session/load", "session/resume"]
        .iter()
        .flat_map(|m| s.agy.received(m))
        .collect();
    let of = |id: &str| opened.iter().find(|m| m["params"]["sessionId"] == id).unwrap()["params"]["mcpServers"].clone();
    assert_eq!(of(&on), server);
    assert_eq!(of(&off), json!([]));
}

#[tokio::test]
async fn a_subtask_is_put_in_the_mode_it_is_kept_to_when_it_starts_and_when_it_is_opened_again() {
    let mut s = Setup::new();
    let kept = Subtask {
        access: Access::Edit,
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
    assert_eq!((mode_of(&s, &id).as_str(), warning), ("accept-edits", None));
    assert_eq!(s.sessions.access(&id), Access::Edit);

    // agy keeps the mode it was last in, a wider one; the record keeps the subtask's.
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.agy.world.lock().unwrap().conversations.get_mut(&id).unwrap().mode = "auto".into();
    s.start_again().await;
    assert_eq!(s.sessions.subtask(&id), Some(kept));
    s.sessions.wake(&id);
    until(|| s.info(&id).hibernation.is_none()).await;
    assert_eq!(mode_of(&s, &id), "accept-edits");
}

#[tokio::test]
async fn a_subtask_whose_mode_cannot_be_set_works_only_in_one_that_asks() {
    let s = Setup::new();
    s.agy.world.lock().unwrap().refuse_auto = true;
    let options = StartOptions {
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
    let (id, warning) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(mode_of(&s, &id), "default");
    assert!(warning.unwrap().contains("既定のモードのまま"));
}

// ---- a subtask that is to change nothing, of a session in auto (4rtofl/Gasho.Daemon#610) ----

/// Starts one: agy is told so of its process.
async fn start_reading(s: &Setup) -> String {
    let options = StartOptions {
        subtask: Some(Subtask {
            access: Access::Auto,
            isolation: Isolation::Read,
            foreign: false,
            elsewhere: false,
            base: None,
            commander: false,
        }),
        ..StartOptions::default()
    };
    let (id, warning) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(warning, None);
    assert!(last_start(s).contains(&READ_ONLY.to_string()));
    id
}

/// Hibernates the session, used once, and wakes it once `meanwhile` is done: in a process of its own.
async fn opened_again(s: &mut Setup, id: &str, meanwhile: impl FnOnce(&Setup)) {
    sent(s, id, "調べて", &AgySwitch::default()).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    meanwhile(s);
    s.start_again().await;
    let before = s.agy.world.lock().unwrap().starts.len();
    s.sessions.wake(id);
    until(|| s.info(id).hibernation.is_none()).await;
    assert_eq!(s.agy.world.lock().unwrap().starts.len(), before + 1);
}

#[tokio::test]
async fn a_subtask_that_changes_nothing_is_in_auto_with_its_writes_refused_also_when_it_is_opened_again() {
    let mut s = Setup::new();
    let id = start_reading(&s).await;
    assert_eq!(mode_of(&s, &id), "auto");
    opened_again(&mut s, &id, |_| {}).await;
    assert_eq!(mode_of(&s, &id), "auto");
    assert!(last_start(&s).contains(&READ_ONLY.to_string()));

    // A session that is no such subtask is told nothing of the kind.
    s.launch().await;
    assert!(!last_start(&s).contains(&READ_ONLY.to_string()));
}

#[tokio::test]
async fn without_gashos_hook_a_subtask_that_changes_nothing_is_in_the_mode_that_asks() {
    let mut s = Setup::new();
    s.hook_on.store(false, Ordering::SeqCst);
    let id = start_reading(&s).await;
    assert_eq!(mode_of(&s, &id), "default");

    // Put in, then taken out while it hibernated: also where agy keeps the mode it was last in.
    s.hook_on.store(true, Ordering::SeqCst);
    opened_again(&mut s, &id, |_| {}).await;
    assert_eq!(mode_of(&s, &id), "auto");
    opened_again(&mut s, &id, |s| {
        s.hook_on.store(false, Ordering::SeqCst);
        s.agy.world.lock().unwrap().conversations.get_mut(&id).unwrap().mode = "auto".into();
    })
    .await;
    assert_eq!(mode_of(&s, &id), "default");
}

#[tokio::test]
async fn a_subtask_that_changes_nothing_leaves_plan_for_auto_only_while_gashos_hook_is_there() {
    let s = Setup::new();
    let id = start_reading(&s).await;
    for (hook, mode) in [(true, "auto"), (false, "default")] {
        s.hook_on.store(hook, Ordering::SeqCst);
        sent(&s, &id, "計画して", &plan(true)).await;
        assert_eq!(planning(&s, &id), ("plan".into(), Some(true)));
        sent(&s, &id, "進めて", &plan(false)).await;
        assert_eq!(planning(&s, &id), (mode.into(), None));
    }
}

#[tokio::test]
async fn in_a_relay_a_subtask_that_changes_nothing_goes_on_in_auto_but_not_one_whose_agy_was_not_told_so() {
    let mut s = Setup::relayed(&ANTIGRAVITY);
    let id = start_reading(&s).await;
    s.stop().await;
    s.start_again().await;
    assert_eq!(mode_of(&s, &id), "auto");
    sent(&s, &id, "計画して", &plan(true)).await;
    sent(&s, &id, "進めて", &plan(false)).await;
    assert_eq!(planning(&s, &id), ("auto".into(), None));

    // As a gasho-daemon from before #610 started it and kept it: its agy goes on in the relay.
    s.agy.switch(&id, "default");
    until(|| s.sessions.access(&id) == Access::Ask).await;
    s.stop().await;
    let mut kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    assert_eq!(
        kept[0].as_object_mut().unwrap().remove("writesRefused"),
        Some(json!(true))
    );
    std::fs::write(&s.file, kept.to_string()).unwrap();
    s.start_again().await;
    sent(&s, &id, "計画して", &plan(true)).await;
    sent(&s, &id, "進めて", &plan(false)).await;
    assert_eq!(planning(&s, &id), ("default".into(), None));
    assert_eq!(s.agy.world.lock().unwrap().starts.len(), 1);
}

// ---- what an input switches: Plan and the orchestration tools (4rtofl/Gasho.Daemon#585) ----

fn plan(on: bool) -> AgySwitch {
    AgySwitch {
        plan: Some(on),
        ..AgySwitch::default()
    }
}

fn orchestration(on: bool) -> AgySwitch {
    AgySwitch {
        orchestration: Some(on),
        ..AgySwitch::default()
    }
}

/// Which of `methods` the agent received, in the order it did.
fn order(s: &Setup, methods: &[&'static str]) -> Vec<&'static str> {
    let w = s.agy.world.lock().unwrap();
    w.received
        .iter()
        .filter_map(|m| methods.iter().find(|n| m["method"] == **n).copied())
        .collect()
}

/// Sends `text` with `switch`, all of which is switched, and waits until its turn has ended.
async fn sent(s: &Setup, id: &str, text: &str, switch: &AgySwitch) {
    let n = s.agy.received("session/prompt").len();
    went(&s.sessions.input(id, said(text), switch).await);
    until(|| s.agy.received("session/prompt").len() == n + 1).await;
    s.idle(id).await;
}

/// The texts of the last prompt the agent was sent.
fn last_prompt(s: &Setup) -> Vec<String> {
    let last = s.agy.received("session/prompt").pop().unwrap();
    let blocks = last["params"]["prompt"].as_array().unwrap().clone();
    blocks.iter().map(|b| b["text"].as_str().unwrap().to_string()).collect()
}

/// The mode the agent has the session in, and whether Gasho shows it in Plan.
fn planning(s: &Setup, id: &str) -> (String, Option<bool>) {
    (mode_of(s, id), s.info(id).plan)
}

#[tokio::test]
async fn an_input_puts_a_session_in_plan_and_back_in_the_mode_it_was_in() {
    for s in [Setup::new(), Setup::qwen()] {
        let id = s.launch().await;
        // The person's, chosen in the agent's own screen: not the one it was started in.
        s.agy.switch(&id, "accept-edits");
        until(|| s.sessions.access(&id) == Access::Edit).await;
        sent(&s, &id, "計画して", &plan(true)).await;
        assert_eq!(planning(&s, &id), ("plan".into(), Some(true)));
        assert!(
            order(&s, &["session/set_config_option", "session/prompt"])
                .ends_with(&["session/set_config_option", "session/prompt"])
        );
        // It stays until it is switched back.
        sent(&s, &id, "続けて", &AgySwitch::default()).await;
        assert_eq!(planning(&s, &id), ("plan".into(), Some(true)));
        sent(&s, &id, "進めて", &plan(false)).await;
        assert_eq!(planning(&s, &id), ("accept-edits".into(), None));
    }
}

#[tokio::test]
async fn plan_that_the_agent_leaves_or_takes_by_itself_shows_and_is_left_for_the_mode_before_it() {
    let s = Setup::new();
    let id = s.launch().await;
    sent(&s, &id, "計画して", &plan(true)).await;
    s.agy.switch(&id, "accept-edits");
    until(|| s.info(&id).plan.is_none()).await;
    // Its mode alone is told, too.
    s.agy.tell(
        &id,
        json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" }),
    );
    until(|| s.info(&id).plan == Some(true)).await;
    sent(&s, &id, "進めて", &plan(false)).await;
    assert_eq!(planning(&s, &id), ("accept-edits".into(), None));
}

// agy opens a conversation again in its default mode.
#[tokio::test]
async fn a_session_in_plan_is_put_in_it_again_after_hibernating_and_a_restart_and_left_for_the_mode_before_it() {
    let mut s = Setup::new();
    let id = s.launch().await;
    sent(&s, &id, "計画して", &plan(true)).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    assert_eq!(s.info(&id).plan, Some(true));
    s.start_again().await;
    assert_eq!(s.info(&id).plan, Some(true));
    s.sessions.wake(&id);
    until(|| s.info(&id).hibernation.is_none()).await;
    assert_eq!(planning(&s, &id), ("plan".into(), Some(true)));
    sent(&s, &id, "進めて", &plan(false)).await;
    assert_eq!(planning(&s, &id), ("auto".into(), None));
}

#[tokio::test]
async fn plan_that_cannot_be_switched_is_left_with_why_and_the_text_goes() {
    let s = Setup::new();
    let id = s.launch().await;
    s.agy.world.lock().unwrap().refuse = Some("plan");
    let r = s.sessions.input(&id, said("計画して"), &plan(true)).await;
    went_without(&r, SwitchField::Plan, "not available");
    until(|| s.agy.received("session/prompt").len() == 1).await;
    s.idle(&id).await;
    assert_eq!(planning(&s, &id), ("auto".into(), None));

    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    let r = s.sessions.input(&id, said("足して"), &plan(true)).await;
    went_without(&r, SwitchField::Plan, "作業中");
    s.idle(&id).await;
    assert_eq!(s.agy.received("session/prompt").len(), 3);
    assert_eq!(modes_set(&s, &id), ["auto", "plan"]);

    // Out of Plan, too: it goes on planning, not in a mode nobody chose.
    s.agy.world.lock().unwrap().refuse = None;
    sent(&s, &id, "計画して", &plan(true)).await;
    s.agy.world.lock().unwrap().refuse_auto = true;
    let r = s.sessions.input(&id, said("進めて"), &plan(false)).await;
    went_without(&r, SwitchField::Plan, "not available");
    assert_eq!(planning(&s, &id), ("plan".into(), Some(true)));
}

#[tokio::test]
async fn allowing_the_plan_qwen_code_asks_to_go_ahead_with_leaves_plan() {
    let s = Setup::qwen();
    let id = s.launch().await;
    sent(&s, &id, "計画して", &plan(true)).await;
    s.agy.ask(
        "p1",
        "session/request_permission",
        json!({
            "sessionId": id,
            "toolCall": { "toolCallId": "p1", "status": "pending", "title": "Would you like to proceed?", "kind": "switch_mode",
                "content": [], "locations": [], "rawInput": { "plan": "1. 入口を直す" }, "_meta": { "toolName": "exit_plan_mode" } },
            "options": [
                { "optionId": "restore_previous", "name": "Yes, restore previous mode", "kind": "allow_once" },
                { "optionId": "proceed_always", "name": "Yes, and auto-accept edits", "kind": "allow_always" },
                { "optionId": "proceed_once", "name": "Yes, and manually approve edits", "kind": "allow_once" },
                { "optionId": "cancel", "name": "No, keep planning (esc)", "kind": "reject_once" },
            ],
        }),
    );
    let p = s.waiting(&id).await;
    // Not as Claude Code's plan, whose card asks for the mode to go on in and what to change: Qwen Code takes neither.
    let card = s.info(&id).permission_requests.unwrap().remove(0);
    assert!(card.plan.is_none() && card.input.contains("1. 入口を直す"), "{card:?}");
    assert_eq!(s.sessions.answer(&id, &p, PermissionDecision::Allow, None), None);
    until(|| answer_to(&s, "p1").is_some()).await;
    assert_eq!(
        answer_to(&s, "p1").unwrap(),
        json!({ "outcome": { "outcome": "selected", "optionId": "restore_previous" } })
    );
    s.agy.tell(
        &id,
        json!({ "sessionUpdate": "current_mode_update", "currentModeId": "default" }),
    );
    until(|| s.info(&id).plan.is_none()).await;
}

/// The sessions of `s` with a key for the tools that gasho-daemon answers.
fn keyed(s: &Setup) -> Arc<AgySessions> {
    let mut o = s.options();
    o.screen_keys = Some(Arc::new(crate::session_args::tests::OneKey::default()));
    AgySessions::new(o)
}

/// What a session/load or session/resume gave the conversation: the words of its tools, and the rule.
fn opened_with(m: &Value) -> (Value, Value) {
    let p = &m["params"];
    (
        p["mcpServers"][0]["args"][2].clone(),
        p["_meta"]["antigravity"]["systemPrompt"]["append"].clone(),
    )
}

#[tokio::test]
async fn a_session_started_without_the_orchestration_tools_is_opened_again_with_them_before_the_message_that_asks() {
    let with_them = (json!("orchestration"), json!(crate::orchestration::RULE_TEXT));
    // One nothing was said in is loaded, not resumed.
    for (open, used) in [("session/resume", true), ("session/load", false)] {
        let mut s = Setup::new();
        s.sessions = keyed(&s);
        let id = s.launch().await;
        if used {
            sent(&s, &id, "一つめ", &AgySwitch::default()).await;
        }
        assert_eq!((s.sessions.orchestration(&id), s.info(&id).orchestration), (None, None));
        sent(&s, &id, "任せて", &orchestration(true)).await;
        assert!(order(&s, &["session/new", open, "session/prompt"]).ends_with(&[open, "session/prompt"]));
        assert_eq!(opened_with(&s.agy.received(open)[0]), with_them);
        assert_eq!(s.sessions.orchestration(&id), Some(true));
        assert_eq!(
            (s.info(&id).orchestration, mode_of(&s, &id).as_str()),
            (Some(true), "auto")
        );
        until(|| s.agy.world.lock().unwrap().running == 1).await;
        assert_eq!(last_prompt(&s), ["任せて"]);

        // agy does not keep a rule it was given so: it is given again with the tools.
        s.sessions.hibernate_idle(0).await;
        until(|| s.agy.world.lock().unwrap().running == 0).await;
        s.sessions = keyed(&s);
        s.sessions.load().await;
        assert_eq!(s.sessions.orchestration(&id), Some(true));
        s.sessions.wake(&id);
        until(|| s.info(&id).hibernation.is_none()).await;
        assert_eq!(opened_with(&s.agy.received("session/resume").pop().unwrap()), with_them);
        assert_eq!(s.info(&id).orchestration, Some(true));
    }
}

// 4rtofl/Gasho.Daemon#430, 10
#[tokio::test]
async fn a_session_given_the_orchestration_tools_since_keeps_its_browser_tools() {
    let s = Setup::new();
    let options = StartOptions {
        browser: true,
        ..StartOptions::default()
    };
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    sent(&s, &id, "一つめ", &AgySwitch::default()).await;
    sent(&s, &id, "任せて", &orchestration(true)).await;
    let (words, _) = opened_with(&s.agy.received("session/resume")[0]);
    assert_eq!(words, "browser,orchestration");
    assert!(s.sessions.has_browser(&id));
}

#[tokio::test]
async fn orchestration_switched_off_stays_so_over_a_restart_and_on_again_is_told_with_the_message() {
    let mut s = Setup::new();
    s.sessions = keyed(&s);
    let options = StartOptions {
        orchestration: true,
        ..StartOptions::default()
    };
    let (id, _) = s
        .sessions
        .start(&s.cwd, None, None, None, None, None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(s.info(&id).orchestration, Some(true));
    // It has had them, and the rule, since its start.
    sent(&s, &id, "一つめ", &orchestration(true)).await;
    assert_eq!(last_prompt(&s), ["一つめ"]);
    sent(&s, &id, "二つめ", &orchestration(false)).await;
    assert_eq!(s.agy.world.lock().unwrap().started, 1);
    let off = |s: &Setup| s.sessions.orchestration(&id) == Some(false) && s.info(&id).orchestration.is_none();
    assert!(off(&s));

    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.sessions = keyed(&s);
    s.sessions.load().await;
    assert!(off(&s));
    s.sessions.wake(&id);
    until(|| s.info(&id).hibernation.is_none()).await;
    assert!(off(&s));

    sent(&s, &id, "また任せて", &orchestration(true)).await;
    assert_eq!(s.sessions.orchestration(&id), Some(true));
    let told = last_prompt(&s);
    assert_eq!((told.len(), told[0].as_str()), (2, "また任せて"));
    assert!(!told[1].contains(crate::orchestration::RULE_TEXT), "{told:?}");
    sent(&s, &id, "続けて", &AgySwitch::default()).await;
    assert_eq!(last_prompt(&s), ["続けて"]);
    let by_person: Vec<String> = s
        .texts(&id)
        .into_iter()
        .filter(|(r, _)| *r == User)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(by_person, ["一つめ", "二つめ", "また任せて", "続けて"]);

    // Nothing is opened again to switch it off: also while agy works.
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    went(&s.sessions.input(&id, said("足して"), &orchestration(false)).await);
    assert!(off(&s));
}

// The screen asks for them with each input until the session says it has them.
#[tokio::test]
async fn inputs_sent_while_the_session_wakes_open_it_once_with_the_orchestration_tools_and_the_last_switch_stays() {
    for last in [true, false] {
        let mut s = Setup::new();
        s.sessions = keyed(&s);
        let id = hibernated(&s).await;
        let gate = hold(&s, "session/resume");
        s.sessions.wake(&id);
        until(|| s.agy.received("session/resume").len() == 1).await;
        let input = |text: &'static str, on: bool| {
            let (me, id) = (s.sessions.clone(), id.clone());
            tokio::spawn(async move { me.input(&id, said(text), &orchestration(on)).await })
        };
        let first = input("任せて", true);
        until(|| s.sessions.waiting_inputs() == 1).await;
        let second = input("続けて", last);
        until(|| s.sessions.waiting_inputs() == 2).await;
        gate.notify_one();
        went(&first.await.unwrap());
        went(&second.await.unwrap());
        until(|| s.agy.received("session/prompt").len() == 3).await;
        s.idle(&id).await;

        // As it was, which was under way, then with them.
        let opened: Vec<Value> = s
            .agy
            .received("session/resume")
            .iter()
            .map(|m| opened_with(m).0)
            .collect();
        assert_eq!(opened, [Value::Null, json!("orchestration")]);
        assert_eq!(s.sessions.orchestration(&id), Some(last));
        assert_eq!(s.info(&id).orchestration, last.then_some(true));
    }
}

#[tokio::test]
async fn a_session_that_cannot_be_opened_with_the_orchestration_tools_goes_on_without_them() {
    let mut s = Setup::new();
    s.sessions = keyed(&s);
    let id = s.launch().await;
    let refuse = |times: usize| s.agy.world.lock().unwrap().refuse_open = times;
    let prompts = || s.agy.received("session/prompt").len();
    // agy would have to be ended.
    s.sessions.input(&id, said("長く書いて"), &AgySwitch::default()).await;
    until(|| s.info(&id).status == SessionStatus::Busy).await;
    let r = s.sessions.input(&id, said("足して"), &orchestration(true)).await;
    went_without(&r, SwitchField::Orchestration, "作業中");
    s.idle(&id).await;
    assert_eq!((prompts(), s.agy.world.lock().unwrap().started), (2, 1));

    refuse(1);
    let r = s.sessions.input(&id, said("任せて"), &orchestration(true)).await;
    went_without(&r, SwitchField::Orchestration, "cannot start the MCP server");
    until(|| prompts() == 3).await;
    s.idle(&id).await;
    assert_eq!((s.sessions.orchestration(&id), s.info(&id).orchestration), (None, None));
    assert_eq!(mode_of(&s, &id), "auto");

    // Not even without them: the message waits, and the session says why.
    refuse(3);
    let r = s.sessions.input(&id, said("もう一度"), &orchestration(true)).await;
    went_without(&r, SwitchField::Orchestration, "cannot start the MCP server");
    assert_eq!(r.queued, Some(true));
    until(|| s.agy.world.lock().unwrap().refuse_open == 0).await;
    until(|| s.info(&id).resume_error.is_some()).await;
    assert_eq!(prompts(), 3);
    s.sessions.wake(&id);
    until(|| prompts() == 4).await;
    assert_eq!(last_prompt(&s), ["もう一度"]);
    assert_eq!(s.sessions.orchestration(&id), None);
}

// ---- why agy does not switch (4rtofl/Gasho.Daemon#637) ----

/// What the log has once agy has refused to switch what each of `lines` tells of, as it says `why`: in words of this
/// test's own, as the sessions of the tests that run meanwhile have the same id.
async fn refusals_logged(why: &str, lines: [String; 3]) {
    // The mode's is the last.
    let last = format!("{} {why}", lines[2]);
    until(|| !shown_with(&last).is_empty()).await;
    for line in lines {
        assert_logged(
            &format!("{line} {why}"),
            &format!("{line} session/set_config_option: … (code -32603)"),
        );
    }
}

#[tokio::test]
async fn why_agy_does_not_switch_is_told_whole_and_the_files_of_the_log_have_its_code_and_not_what_it_said() {
    const WHY: &str = "no seat for Tailspin";
    let mut s = Setup::new();
    for option in ["model", "thought_level", "mode"] {
        let mut w = s.agy.world.lock().unwrap();
        w.refuse_config.insert(option, internal_error(WHY));
    }
    let defaults = AgentDefault {
        model: Some("claude-sonnet-5-5".into()),
        effort: Some("low".into()),
    };
    let options = StartOptions::default();
    let (id, warning) = s
        .sessions
        .start(&s.cwd, None, None, None, Some(&defaults), None, false, &options, None)
        .await
        .unwrap();
    assert_eq!(
        warning,
        Some(format!(
            "モデルを設定できず、Antigravity の既定のモデルで起動しました：{WHY}\n思考レベルを設定できず、Antigravity の既定のまま起動しました：{WHY}\nAntigravity を auto のモードにできず、既定のモードのまま起動しました：{WHY}"
        ))
    );
    let lines = |again: &str| {
        ["model", "thinking level", "mode"]
            .map(|what| format!("could not set the {what} of Antigravity's session {id}{again}"))
    };
    refusals_logged(WHY, lines("")).await;

    // Of an input that switches, the person alone is told.
    let switch = to(Some("claude-sonnet-5-5"), Some("low"));
    let r = s.sessions.input(&id, said("切り替えて"), &switch).await;
    assert_eq!(
        r.warning,
        Some(format!(
            "モデルを切り替えられませんでした：{WHY}\n思考レベルを切り替えられませんでした：{WHY}"
        ))
    );
    s.idle(&id).await;
    let r = s.sessions.input(&id, said("計画して"), &plan(true)).await;
    assert_eq!(r.warning, Some(format!("Plan を切り替えられませんでした：{WHY}")));
    s.idle(&id).await;

    // Opened again, it is switched again.
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    s.start_again().await;
    s.sessions.wake(&id);
    refusals_logged(WHY, lines(" again")).await;
    assert_eq!(kept_with("Tailspin"), Vec::<String>::new());
}

// The model kept is the one agy last said the session runs on.
#[tokio::test]
async fn a_model_agy_has_no_longer_is_not_named_in_the_files_of_the_log_as_its_session_is_opened_again() {
    let mut s = Setup::new();
    let id = s.launch().await;
    s.sessions.input(&id, said("最初"), &AgySwitch::default()).await;
    s.idle(&id).await;
    s.sessions.hibernate_idle(0).await;
    until(|| s.agy.world.lock().unwrap().running == 0).await;
    let mut kept: Value = serde_json::from_str(&std::fs::read_to_string(&s.file).unwrap()).unwrap();
    kept[0]["model"] = json!("wingtip-1");
    std::fs::write(&s.file, kept.to_string()).unwrap();
    s.start_again().await;
    s.sessions.wake(&id);
    let line = format!(
        "could not set the model of Antigravity's session {id} again このモデルは、この Antigravity にありません"
    );
    let shown = format!("{line}：wingtip-1");
    until(|| !shown_with(&shown).is_empty()).await;
    assert_logged(&shown, &format!("{line}：…"));
}

// 4rtofl/Gasho.Epic#1842
#[tokio::test]
async fn the_permissions_of_a_session_that_is_not_codexs_are_neither_shown_nor_changed() {
    let s = Setup::new();
    let id = s.sessions.launch(&s.cwd, None, None, None).await.unwrap();
    let info = || s.sessions.sessions().into_iter().find(|i| i.session_id == id).unwrap();
    assert_eq!(info().permissions, None);
    let before = mode_of(&s, &id);
    for permission in ["auto", "default", "read-only", "full-access"] {
        let r = s.sessions.set_permissions(&id, permission).await;
        assert!(!r.ok, "{r:?}");
        assert_eq!(r.error.as_deref(), Some(crate::codex_permissions::NOT_CODEX));
    }
    assert_eq!(mode_of(&s, &id), before);
    assert_eq!(info().permissions, None);
}
