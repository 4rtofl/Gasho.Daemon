// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A session with the orchestration tools whose work goes on in a new one once it is under a usage limit
// (daemon/orchestration/handoff.rs; 4rtofl/Gasho.Daemon#512).
use gasho_protocol::{OrchestrationLimitKind, OrchestrationModel, SessionHandoff, SessionInfo};

use super::*;
use crate::orchestration::Isolation;
use crate::orchestration::access::Subtask;

const HYDROGEN: &str = "gemini-4-hydrogen";
/// What the first model of agy is called, which the session runs on.
const NEON_NAME: &str = "Gemini 4 Neon";
const CARBON_NAME: &str = "Gemini 4 Carbon";
/// Longer than it takes to ask the person after a turn.
const QUIET: Duration = Duration::from_millis(300);

/// A daemon with Gasho's MCP server, and a session of agy with the orchestration tools: its id, and their server's key.
async fn commander(f: &mut Fixture) -> (Arc<Daemon>, UnboundedReceiver<String>, String, Value) {
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (id, key) = giver(f, &d, &mut sent).await;
    (d, sent, id, key)
}

fn told(d: &Arc<Daemon>, id: &str) -> SessionInfo {
    let mut all = d.plugin_sessions();
    all.retain(|s| s.session_id == id);
    all.remove(0)
}

fn asked(d: &Arc<Daemon>, id: &str) -> Option<SessionHandoff> {
    told(d, id).handoff
}

/// Sends `text` to the session `id`: what the person is asked about it once the turn has ended.
async fn asked_after(
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    id: &str,
    text: &str,
) -> Option<SessionHandoff> {
    said_to_mock(d, sent, id, text).await;
    tokio::time::sleep(QUIET).await;
    asked(d, id)
}

/// session.handoff: the answer to `handoff` about the session `id`.
async fn answer(
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    id: &str,
    handoff: &str,
    to: Option<&OrchestrationModel>,
) -> Value {
    let mut m = json!({ "type": "session.handoff", "requestId": "handoff", "sessionId": id, "handoff": handoff });
    if let Some(to) = to {
        m["to"] = json!(to);
    }
    ask(d, sent, &mut Vec::new(), serde_json::from_value(m).unwrap()).await
}

/// …which hands its work on to the first of the models offered: the new session, once it has answered its first
/// message, and that message.
async fn handed_on(
    f: &Fixture,
    d: &Arc<Daemon>,
    sent: &mut UnboundedReceiver<String>,
    id: &str,
    h: &SessionHandoff,
) -> (String, String) {
    let r = answer(d, sent, id, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], true, "{r}");
    let new = r["sessionId"].as_str().unwrap().to_string();
    until(|| f.agy.conversation(&new).unwrap().said.len() == 2).await;
    let first = f.agy.conversation(&new).unwrap().said[0].1.clone();
    (new, first)
}

fn models(h: &SessionHandoff) -> Vec<&str> {
    h.candidates.iter().map(|c| c.model.as_str()).collect()
}

/// The key of the orchestration tools of the session started last.
fn last_key(f: &Fixture) -> Value {
    let new = f.agy.received("session/new");
    let server = &new.last().unwrap()["params"]["mcpServers"][0];
    assert_eq!(server["args"], json!(["mcp", "--tools", "visuals,steps,orchestration"]));
    server["env"][0]["value"].clone()
}

fn settings(d: &Arc<Daemon>, settings: Value) {
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(m).unwrap());
}

fn ids(sessions: &[SessionInfo]) -> HashSet<String> {
    sessions.iter().map(|s| s.session_id.clone()).collect()
}

#[tokio::test]
async fn the_person_is_asked_with_the_models_that_can_go_on_and_no_session_is_started() {
    let mut f = Fixture::with_qwen();
    let (d, mut sent, id, _) = commander(&mut f).await;
    d.refresh_qwen().await;
    // Below the share it is asked from.
    agy_used(&d, &[(NEON_NAME, 94.0, 2)]);
    assert_eq!(asked_after(&d, &mut sent, &id, "続けて").await, None);

    agy_used(&d, &[(NEON_NAME, 96.0, 2), (CARBON_NAME, 10.0, 2)]);
    let near = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    assert_eq!(
        (near.limit.agent, near.limit.kind, near.limit.percent),
        (AgentKind::Antigravity, OrchestrationLimitKind::Near, Some(96.0))
    );
    assert_eq!(near.limit.window.minutes.map(|m| m.0), Some(300));
    assert!(near.limit.resets_at.is_some_and(|t| t.0 > crate::util::now_ms()));
    // Of the roles' candidates, those that are here: not its own model again.
    assert_eq!(models(&near), [CARBON]);

    // What the person starts such sessions with comes first. Qwen Code, which cannot be one, is no candidate.
    let qwen = json!({ "agent": "qwen", "model": HYDROGEN });
    settings(
        &d,
        json!({
            "commander": { "agent": "antigravity", "model": HYDROGEN },
            "roles": [{ "name": "設計", "candidates": [qwen, { "agent": "antigravity", "model": CARBON }] }],
        }),
    );
    let again = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    assert_eq!(models(&again), [HYDROGEN, CARBON]);
    assert!(again.candidates.iter().all(|c| c.agent == AgentKind::Antigravity));
    // Still the same question.
    assert_eq!(again.id, near.id);

    // One that is near its own limit is none, and with none left the person is asked all the same.
    agy_used(
        &d,
        &[
            (NEON_NAME, 96.0, 2),
            (CARBON_NAME, 95.0, 2),
            ("Gemini 4 Hydrogen", 99.0, 2),
        ],
    );
    let none = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    assert!(none.candidates.is_empty(), "{none:?}");

    // It stops at the limit.
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    f.agy.world.lock().unwrap().spent.insert(NEON, QUOTA);
    let reached = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    assert_eq!(reached.limit.kind, OrchestrationLimitKind::Reached);
    assert!(reached.limit.resets_at.is_some());
    assert_eq!(models(&reached), [HYDROGEN, CARBON]);
    assert_ne!(reached.id, near.id);
    assert_eq!(d.plugin_sessions().len(), 1);
}

// 4rtofl/Gasho.Daemon#655
#[tokio::test]
async fn the_model_gasho_starts_such_sessions_with_is_suggested_first_until_the_person_chooses_one() {
    for (commander, first) in [
        (None, NEON),
        (
            Some(json!({ "agent": "antigravity", "model": "claude-opus-5-5" })),
            "claude-opus-5-5",
        ),
    ] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, _sent) = f.daemon(Some(AgentStatus::Available));
        let role = |name: &str, model: &str| json!({ "name": name, "candidates": [{ "agent": "antigravity", "model": model }] });
        let mut set = json!({ "roles": [role("設計", HYDROGEN), role("実装", CARBON)] });
        if let Some(c) = commander {
            set["commander"] = c;
        }
        settings(&d, set);
        claude_commander(&f, &d).await;
        d.commander_ended("claude-1", false);
        until(|| asked(&d, "claude-1").is_some()).await;
        assert_eq!(models(&asked(&d, "claude-1").unwrap()), [first, HYDROGEN, CARBON]);
    }
}

#[tokio::test]
async fn once_the_person_answers_that_it_is_not_handed_on_they_are_not_asked_about_that_again() {
    let mut f = Fixture::new();
    let (d, mut sent, id, _) = commander(&mut f).await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let near = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    let r = answer(&d, &mut sent, &id, &near.id, None).await;
    assert_eq!((&r["ok"], r.get("sessionId")), (&json!(true), None), "{r}");
    assert_eq!(asked(&d, &id), None);
    assert_eq!(asked_after(&d, &mut sent, &id, "続けて").await, None);
    // The answer is to a question that is over.
    let r = answer(&d, &mut sent, &id, &near.id, Some(&near.candidates[0])).await;
    assert!(r["error"].as_str().unwrap().contains("もう終わっています"), "{r}");

    // Also when gasho-daemon has started again.
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    agy_used(&d, &[(NEON_NAME, 97.0, 2)]);
    assert_eq!(asked_after(&d, &mut sent, &id, "続けて").await, None);

    // That it stopped is another thing: asked once more, and no more after that.
    f.agy.world.lock().unwrap().spent.insert(NEON, QUOTA);
    let reached = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();
    assert_eq!(answer(&d, &mut sent, &id, &reached.id, None).await["ok"], true);
    assert_eq!(asked_after(&d, &mut sent, &id, "続けて").await, None);
    assert_eq!(d.plugin_sessions().len(), 1);
}

// Told as one that had answered, it would be taken for done.
#[tokio::test]
async fn the_new_session_is_told_that_a_subtask_was_cut_until_it_goes_on() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    let task = json!([{ "prompt": "長く調べる", "isolation": "read", "name": "調査", "role": "実装" }]);
    let given = delegated(&d, &key, task).await;
    let id = given[0]["session"].as_str().unwrap();
    writing(&d, id).await;
    assert!(d.antigravity.interrupt(id).await.ok);
    until(|| told(&d, id).status == SessionStatus::Idle).await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let (new, first) = handed_on(&f, &d, &mut sent, &old, &h).await;
    let line = |state: &str| format!("「調査」（Antigravity の {CARBON}）：{state}。ID {id}");
    let cut = line(
        "途中で中断している（作業は終わっていない）。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください",
    );
    assert!(first.contains(&cut), "{cut} is not in {first}");

    said_to_mock(&d, &mut sent, id, "続けて").await;
    agy_used(&d, &[(CARBON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &new, "続けて").await.unwrap();
    let (_, first) = handed_on(&f, &d, &mut sent, &new, &h).await;
    let done = line("返答を終えている");
    assert!(first.contains(&done), "{done} is not in {first}");
}

// 4rtofl/Gasho.Daemon#563
#[tokio::test]
async fn the_new_session_is_told_that_a_subtask_stopped_with_an_error_and_with_which() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    let error = json!({ "code": -32603, "message": "the model crashed" });
    f.agy.world.lock().unwrap().fails.insert(CARBON, error);
    let task = json!([{ "prompt": "調べる", "isolation": "read", "name": "調査", "role": "実装" }]);
    let given = delegated(&d, &key, task).await;
    let id = given[0]["session"].as_str().unwrap();
    super::ended(&d, id, "failed").await;
    f.agy.world.lock().unwrap().fails.clear();
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let (_, first) = handed_on(&f, &d, &mut sent, &old, &h).await;
    let line = first.lines().find(|l| l.contains(id)).unwrap();
    assert!(
        line.contains("エラーで止まっている") && line.contains("the model crashed"),
        "{line}"
    );
}

// 4rtofl/Gasho.Daemon#546: it was told as one that had answered.
#[tokio::test]
async fn the_new_session_is_told_that_a_subtask_stopped_as_the_person_refused_what_it_asked_for_unless_it_answered() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    let task =
        |prompt: &str, name: &str| json!({ "prompt": prompt, "isolation": "read", "name": name, "role": "実装" });
    let tasks = json!([
        task("権限が要ること", "止まる"),
        task("権限が要ること。断られたら答える", "答える"),
    ]);
    let given = delegated(&d, &key, tasks).await;
    for t in &given {
        refuse(&d, &mut sent, t["session"].as_str().unwrap()).await;
    }
    collected(&d, &key, json!({})).await.unwrap();
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let r = answer(&d, &mut sent, &old, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], true, "{r}");
    let new = r["sessionId"].as_str().unwrap();
    // Not its answer (handed_on): the message has "質問" in it, at which the stand-in asks a question.
    until(|| !f.agy.conversation(new).unwrap().said.is_empty()).await;
    let first = f.agy.conversation(new).unwrap().said[0].1.clone();
    let refused = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まっている（作業は終わっていない）。やり直す前に、利用者に確かめてください";
    for (t, name, state) in [
        (&given[0], "止まる", refused),
        (&given[1], "答える", "返答を終えている"),
    ] {
        let id = t["session"].as_str().unwrap();
        let line = format!("「{name}」（Antigravity の {CARBON}）：{state}。ID {id}");
        assert!(first.contains(&line), "{line} is not in {first}");
    }
}

#[tokio::test]
async fn the_work_goes_on_in_a_new_session_which_is_told_of_it_and_has_its_subtasks() {
    let mut f = Fixture::new();
    repository(&f);
    let (d, mut sent, old, key) = commander(&mut f).await;
    said_to_mock(&d, &mut sent, &old, "入口を直してほしい。工程を書いて").await;
    let tasks = json!([
        { "prompt": "入口を調べる", "isolation": "read", "name": "調査", "role": "実装" },
        { "prompt": "区切り：直す", "isolation": "worktree", "name": "fix", "role": "実装" },
    ]);
    let given = delegated(&d, &key, tasks).await;
    let ended = json!({ "sessions": [given[0]["session"]] });
    assert_eq!(
        collected(&d, &key, ended).await.unwrap()["subtasks"][0]["status"],
        "done"
    );
    super::ended(&d, given[0]["session"].as_str().unwrap(), "done").await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let before = f.agy.conversation(&old).unwrap().said;
    let (new, first) = handed_on(&f, &d, &mut sent, &old, &h).await;

    let c = f.agy.conversation(&new).unwrap();
    assert_eq!((c.cwd.as_str(), c.model.as_str()), (f.folder.as_str(), CARBON));
    let (session, branch) = (
        given[1]["session"].as_str().unwrap(),
        given[1]["branch"].as_str().unwrap(),
    );
    for part in [
        "96% まで使っています".to_string(),
        "入口を直してほしい。工程を書いて".into(),
        "- 終わった：入口を調べる\n- 作業中：入口を直す".into(),
        format!("「調査」（Antigravity の {CARBON}）：返答を終えている。ID "),
        format!("「fix」（Antigravity の {CARBON}）：作業中。ブランチ {branch}。ID {session}"),
        "### 利用者\n\n続けて".into(),
    ] {
        assert!(first.contains(&part), "{part} is not in {first}");
    }
    let info = told(&d, &new);
    assert!(info.name.unwrap().ends_with(" の引き継ぎ"));
    assert_eq!(info.launched_by, None);

    // Its subtasks are the new one's, the one that still works too.
    let new_key = last_key(&f);
    let of_new = HashSet::from([0, 1].map(|i: usize| given[i]["session"].as_str().unwrap().to_string()));
    assert_eq!(ids(&started_by(&d, &new)), of_new);
    assert!(started_by(&d, &old).is_empty());
    let first = given[0]["session"].as_str().unwrap();
    assert_eq!(mark(&d, first), json!({ "firstSessionId": first, "outcome": "done" }));
    assert_eq!(mark(&d, session), json!({ "firstSessionId": session }));
    let r = collected(&d, &new_key, json!({ "waitSeconds": 1 })).await.unwrap();
    let status = |r: &Value, i: usize| {
        let all = r["subtasks"].as_array().unwrap();
        let one = all.iter().find(|s| s["session"] == given[i]["session"]).unwrap();
        one["status"].as_str().unwrap().to_string()
    };
    assert_eq!((status(&r, 0).as_str(), status(&r, 1).as_str()), ("done", "working"));
    assert_eq!(collected(&d, &key, json!({})).await, Ok(json!({ "subtasks": [] })));
    f.agy.release();
    let r = collected(&d, &new_key, json!({})).await.unwrap();
    assert_eq!((status(&r, 0).as_str(), status(&r, 1).as_str()), ("done", "done"));

    // The one before stays, with its conversation, and nothing more is asked about it.
    assert_eq!(f.agy.conversation(&old).unwrap().said, before);
    assert_eq!(asked(&d, &old), None);
    assert_eq!(asked_after(&d, &mut sent, &old, "まだいる？").await, None);

    // gasho-daemon starts again.
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    assert_eq!(ids(&started_by(&d, &new)), of_new);
    let r = collected(&d, &new_key, json!({})).await.unwrap();
    assert_eq!((status(&r, 0).as_str(), status(&r, 1).as_str()), ("done", "done"));
}

#[tokio::test]
async fn a_subtask_that_is_being_started_and_one_that_was_rerouted_are_the_new_sessions_too() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    // The first model of its role stops at its limit, and the session itself works on the next.
    f.agy.world.lock().unwrap().spent.insert(CARBON, QUOTA);
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
    delegated(&d, &key, task).await;
    until(|| started_by(&d, &old).len() == 2).await;
    collected(&d, &key, json!({})).await.unwrap();
    settings(
        &d,
        json!({ "commander": { "agent": "antigravity", "model": HYDROGEN } }),
    );
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    assert_eq!(models(&h), [HYDROGEN]);

    let gate = Arc::new(tokio::sync::Notify::new());
    let asked_so_far = f.agy.received("session/new").len();
    f.agy.world.lock().unwrap().hold.insert("session/new", gate.clone());
    let named = json!([{ "prompt": "調べる", "isolation": "read", "agent": "antigravity", "model": HYDROGEN }]);
    let starting = tokio::spawn({
        let (d, key, task) = (d.clone(), key.clone(), named);
        async move { delegated(&d, &key, task).await }
    });
    until(|| f.agy.received("session/new").len() > asked_so_far).await;
    let (new, _) = handed_on(&f, &d, &mut sent, &old, &h).await;
    assert_eq!(started_by(&d, &new).len(), 2);
    gate.notify_one();
    let given = starting.await.unwrap();
    assert_eq!(given[0]["status"], "started", "{}", given[0]);
    until(|| started_by(&d, &new).len() == 3).await;
    assert!(started_by(&d, &old).is_empty());
}

// 4rtofl/Gasho.Daemon#410: what the replies of a session may hold is kept by what it gives and by what goes on with it.
#[tokio::test]
async fn a_subtask_and_the_session_the_work_is_handed_on_to_have_the_tables_and_the_cards_of_the_one_before() {
    for (parts, words) in [
        (json!({ "g2rusl": true }), "visuals,steps,g2rusl"),
        (json!({ "g2rusl": true, "tables": true }), "visuals,steps,table,g2rusl"),
        (json!({}), "visuals,steps"),
    ] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        let mut launch = json!({ "type": "session.launch", "requestId": "giver", "cwd": f.folder, "agent": "antigravity", "orchestration": true });
        launch
            .as_object_mut()
            .unwrap()
            .extend(parts.as_object().unwrap().clone());
        let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
        assert_eq!(r["ok"], true, "{r}");
        let old = r["sessionId"].as_str().unwrap().to_string();
        let last = || f.agy.received("session/new").last().unwrap()["params"]["mcpServers"][0].clone();
        let of_commander = json!(["mcp", "--tools", format!("{words},orchestration")]);
        assert_eq!(last()["args"], of_commander);

        let key = last()["env"][0]["value"].clone();
        let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
        let given = delegated(&d, &key, task).await;
        assert_eq!(given[0]["status"], "started", "{}", given[0]);
        assert_eq!(last()["args"], json!(["mcp", "--tools", words]));
        super::ended(&d, given[0]["session"].as_str().unwrap(), "done").await;

        agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
        let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
        handed_on(&f, &d, &mut sent, &old, &h).await;
        assert_eq!(last()["args"], of_commander);
    }
}

#[tokio::test]
async fn it_can_be_handed_on_again_with_what_the_work_was_for_at_first() {
    let mut f = Fixture::new();
    let (d, mut sent, first, _) = commander(&mut f).await;
    said_to_mock(&d, &mut sent, &first, "入口を直してほしい").await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &first, "続けて").await.unwrap();
    let (second, _) = handed_on(&f, &d, &mut sent, &first, &h).await;

    agy_used(&d, &[(CARBON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &second, "次へ").await.unwrap();
    assert_eq!(models(&h), [NEON]);
    let (third, said) = handed_on(&f, &d, &mut sent, &second, &h).await;
    let goal = "## 当初の目的（利用者のはじめの指示）\n\n入口を直してほしい\n\n";
    assert!(said.contains(goal), "{said}");
    assert_eq!(told(&d, &third).name, told(&d, &second).name);
}

#[tokio::test]
async fn the_new_session_asks_the_person_about_all_that_the_one_before_asked_about() {
    for (mode, kept, looks) in [
        ("auto", "auto", "auto"),
        ("accept-edits", "accept-edits", "default"),
        ("default", "default", "default"),
        ("plan", "default", "default"),
    ] {
        let mut f = Fixture::new();
        let (d, mut sent, old, _) = commander(&mut f).await;
        f.agy.switch(&old, mode);
        until(|| d.antigravity.access(&old) == Access::of_acp(Some(mode))).await;
        agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
        let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
        let (new, _) = handed_on(&f, &d, &mut sent, &old, &h).await;
        assert_eq!(f.agy.conversation(&new).unwrap().mode, kept, "{mode}");
        // What it gives goes no further either.
        let key = last_key(&f);
        let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
        let t = delegated(&d, &key, task).await;
        let subtask = f.agy.conversation(t[0]["session"].as_str().unwrap()).unwrap();
        assert_eq!(subtask.mode, looks, "{mode}");
    }
}

// 4rtofl/Gasho.Daemon#430: it goes on with the same work, in a browser of its own. A subtask is given none.
#[tokio::test]
async fn the_new_session_has_the_browser_tools_only_if_the_one_before_had_them() {
    for browser in [true, false] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        let launch = json!({ "type": "session.launch", "requestId": "giver", "cwd": f.folder, "agent": "antigravity",
            "orchestration": true, "browser": browser });
        let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
        let old = r["sessionId"].as_str().unwrap();
        assert_eq!(d.has_browser(old), browser);
        agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
        let h = asked_after(&d, &mut sent, old, "続けて").await.unwrap();
        let (new, _) = handed_on(&f, &d, &mut sent, old, &h).await;
        assert_eq!(d.has_browser(&new), browser);
        let server = f.agy.received("session/new").last().unwrap()["params"]["mcpServers"][0].clone();
        assert_eq!(server["args"][2].as_str().unwrap().contains("browser"), browser);
        let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
        let t = delegated(&d, &server["env"][0]["value"], task).await;
        assert!(!d.has_browser(t[0]["session"].as_str().unwrap()));
    }
}

// 4rtofl/Gasho.Daemon#521: the app asked for it, and shows what the new session puts in its replies too. A subtask is given
// none.
#[tokio::test]
async fn the_new_session_has_the_tool_for_html_only_if_the_one_before_had_it() {
    for html in [true, false] {
        let mut f = Fixture::new();
        f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
        let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
        let launch = json!({ "type": "session.launch", "requestId": "giver", "cwd": f.folder, "agent": "antigravity",
            "orchestration": true, "html": html });
        let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
        let old = r["sessionId"].as_str().unwrap();
        assert_eq!(d.has_html(old), html);
        agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
        let h = asked_after(&d, &mut sent, old, "続けて").await.unwrap();
        let (new, _) = handed_on(&f, &d, &mut sent, old, &h).await;
        assert_eq!(d.has_html(&new), html);
        let server = f.agy.received("session/new").last().unwrap()["params"]["mcpServers"][0].clone();
        assert_eq!(server["args"][2].as_str().unwrap().contains("html"), html);
        let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
        let t = delegated(&d, &server["env"][0]["value"], task).await;
        assert!(!d.has_html(t[0]["session"].as_str().unwrap()));
    }
}

/// The session claude-1 (claude_giver), near the 5 hours of its plan, with a conversation; no other model of Claude
/// Code is to be used either.
async fn claude_commander(f: &Fixture, d: &Arc<Daemon>) {
    claude_giver(f, d);
    let info = SessionInfo {
        model: Some("Opus 5.5".into()),
        ..crate::daemon::new_session_for_tests("claude-1", &f.folder)
    };
    d.state.lock().unwrap().tracked.insert("claude-1".into(), info);
    let project = f.tmp.path().join("claude-dir/projects");
    let project = project.join(crate::history::project_dir_name(&f.folder));
    std::fs::create_dir_all(&project).unwrap();
    let steps = json!({ "steps": [{ "title": "入口を調べる", "status": "in_progress" }] });
    let lines = [
        json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "入口を直してほしい" } }),
        json!({ "type": "assistant", "uuid": "a1", "message": { "role": "assistant", "model": "claude-opus-5-5", "content": [
            { "type": "tool_use", "id": "t1", "name": "mcp__gasho__set_steps", "input": steps } ] } }),
        json!({ "type": "user", "uuid": "u2", "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t1", "content": "工程を受けました" } ] } }),
        json!({ "type": "assistant", "uuid": "a2", "message": { "role": "assistant", "model": "claude-opus-5-5", "content": [
            { "type": "text", "text": "調べはじめました" } ] } }),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(project.join("claude-1.jsonl"), text).unwrap();
    d.follow("claude-1", crate::transcript::ClaudeState::default()).await;
    let window = json!({ "percent": 96.0, "resetsAt": crate::util::now_ms() + 3_600_000 });
    let usage = json!({ "at": crate::util::now_ms(), "available": true, "fiveHour": window, "models": [] });
    let usage = serde_json::from_value(usage).unwrap();
    let limits = crate::daemon::reads::Limits::Claude(usage);
    d.limits_read(crate::accounts::Agent::Claude, crate::accounts::HOME, &limits);
}

// Its screen does not say in which mode it is here: it is taken to change nothing without asking.
#[tokio::test]
async fn the_work_of_claude_code_goes_on_in_another_agent_that_is_kept_to_what_it_could_do() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    claude_commander(&f, &d).await;
    d.commander_ended("claude-1", false);
    until(|| asked(&d, "claude-1").is_some()).await;
    let h = asked(&d, "claude-1").unwrap();
    assert_eq!(models(&h), [NEON, CARBON]);
    let (new, first) = handed_on(&f, &d, &mut sent, "claude-1", &h).await;
    for part in [
        "Claude Code の 5 時間の利用枠を 96% まで使っています",
        "## 当初の目的（利用者のはじめの指示）\n\n入口を直してほしい\n\n",
        "- 作業中：入口を調べる",
        "### 前のセッション\n\n調べはじめました",
    ] {
        assert!(first.contains(part), "{part} is not in {first}");
    }
    let kept = Subtask {
        access: Access::Read,
        isolation: Isolation::Worktree,
        foreign: true,
        elsewhere: false,
        base: None,
        commander: true,
    };
    assert_eq!(d.antigravity.subtask(&new), Some(kept.clone()));
    assert_eq!(f.agy.conversation(&new).unwrap().mode, "default");

    // As when it is handed on to a session of the same agent.
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &new, "続けて").await.unwrap();
    let (third, _) = handed_on(&f, &d, &mut sent, &new, &h).await;
    let kept = Subtask {
        access: Access::Ask,
        ..kept
    };
    assert_eq!(d.antigravity.subtask(&third), Some(kept));
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]);
    let t = delegated(&d, &last_key(&f), task).await;
    let subtask = d.antigravity.subtask(t[0]["session"].as_str().unwrap()).unwrap();
    assert!(subtask.foreign && !subtask.commander, "{subtask:?}");
}

#[tokio::test]
async fn an_agent_that_is_allowed_more_than_the_session_is_no_candidate() {
    let f = Fixture::new();
    let home = f.tmp.path().join("agy-home").join(crate::accounts::AGY_DIR);
    std::fs::create_dir_all(&home).unwrap();
    let allowed = json!({ "permissions": { "allow": ["command(git push)"] } });
    std::fs::write(home.join("settings.json"), allowed.to_string()).unwrap();
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    claude_commander(&f, &d).await;
    d.commander_ended("claude-1", false);
    until(|| asked(&d, "claude-1").is_some()).await;
    assert!(asked(&d, "claude-1").unwrap().candidates.is_empty());
}

#[tokio::test]
async fn when_no_session_can_go_on_it_is_said_why_and_all_stays_as_it_was() {
    let mut f = Fixture::new();
    let (d, mut sent, id, key) = commander(&mut f).await;
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
    delegated(&d, &key, task).await;
    collected(&d, &key, json!({})).await.unwrap();
    let given = ids(&started_by(&d, &id));
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &id, "続けて").await.unwrap();

    // agy was logged out since.
    f.agy.world.lock().unwrap().logged_in = false;
    let r = answer(&d, &mut sent, &id, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().is_some_and(|e| !e.is_empty()), "{r}");
    assert_eq!(asked(&d, &id), Some(h.clone()));
    assert_eq!(ids(&started_by(&d, &id)), given);
    f.agy.world.lock().unwrap().logged_in = true;
    d.state.lock().unwrap().antigravity.as_mut().unwrap().status = AgentStatus::Available;

    // The model was used up since: what can go on now is shown.
    agy_used(&d, &[(NEON_NAME, 96.0, 2), (CARBON_NAME, 99.0, 2)]);
    let r = answer(&d, &mut sent, &id, &h.id, Some(&h.candidates[0])).await;
    assert!(r["error"].as_str().unwrap().contains("いまは引き継げません"), "{r}");
    let now = asked(&d, &id).unwrap();
    assert_eq!((now.id.as_str(), now.candidates.len()), (h.id.as_str(), 0));
    assert_eq!(ids(&started_by(&d, &id)), given);
    assert_eq!(d.plugin_sessions().len(), 1 + given.len());
}

#[tokio::test]
async fn the_session_before_no_longer_works_once_its_work_was_handed_on() {
    let mut f = Fixture::new();
    let (d, mut sent, old, _) = commander(&mut f).await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let input = json!({ "type": "session.input", "requestId": "in", "sessionId": old, "text": "長く書いて" });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(input).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    until(|| {
        f.agy
            .conversation(&old)
            .unwrap()
            .said
            .last()
            .is_some_and(|s| s.1 == "長く書いて")
    })
    .await;
    assert!(f.agy.received("session/cancel").is_empty());
    let r = answer(&d, &mut sent, &old, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], true, "{r}");
    let stopped = f.agy.received("session/cancel");
    assert_eq!((stopped.len(), &stopped[0]["params"]["sessionId"]), (1, &json!(old)));
    tokio::time::sleep(QUIET).await;
    assert_eq!(asked(&d, &old), None);
    assert_eq!(d.plugin_sessions().len(), 2);

    // Nor does anything but the person have it go on, also when gasho-daemon has started again.
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    for (from, taken) in [
        (InputFrom::Automation, false),
        (InputFrom::Control, false),
        (InputFrom::Screen, true),
    ] {
        let r = d
            .input_from("late", &old, "続けて", Switches::default(), Vec::new(), from)
            .await;
        assert_eq!(r.ok, taken, "{r:?}");
    }
}

#[tokio::test]
async fn the_work_of_a_session_that_does_not_stop_is_not_handed_on() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
    delegated(&d, &key, task).await;
    collected(&d, &key, json!({})).await.unwrap();
    let given = ids(&started_by(&d, &old));
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();
    let input = json!({ "type": "session.input", "requestId": "in", "sessionId": old, "text": "区切り：直す" });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(input).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    until(|| told(&d, &old).status == gasho_protocol::SessionStatus::Busy).await;
    // agy does not take the stop.
    let gate = Arc::new(tokio::sync::Notify::new());
    f.agy.world.lock().unwrap().hold.insert("session/cancel", gate);
    let prompts = f.agy.received("session/prompt").len();
    let r = answer(&d, &mut sent, &old, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("止められなかった"), "{r}");
    // No other session works in its folder, its subtasks are its own, and it can be answered again.
    assert_eq!(f.agy.received("session/prompt").len(), prompts);
    assert_eq!(d.plugin_sessions().len(), 1 + given.len());
    assert_eq!(ids(&started_by(&d, &old)), given);
    assert_eq!(asked(&d, &old), Some(h));
}

#[tokio::test]
async fn when_the_new_session_cannot_be_sent_its_first_message_every_subtask_stays_with_the_one_before() {
    let mut f = Fixture::new();
    let (d, mut sent, old, key) = commander(&mut f).await;
    let task =
        |prompt: &str, name: &str| json!({ "prompt": prompt, "isolation": "read", "name": name, "role": "実装" });
    let tasks = json!([
        task("調べる", "終わった"),
        task("権限が要ること", "確認待ち"),
        task("区切り：調べる", "途中で終わる"),
    ]);
    let given = delegated(&d, &key, tasks).await;
    let session = |i: usize| given[i]["session"].as_str().unwrap().to_string();
    let ended = json!({ "sessions": [session(0)] });
    assert_eq!(
        collected(&d, &key, ended).await.unwrap()["subtasks"][0]["status"],
        "done"
    );
    until(|| told(&d, &session(1)).permission_requests.is_some()).await;
    writing(&d, &session(2)).await;
    agy_used(&d, &[(NEON_NAME, 96.0, 2)]);
    let h = asked_after(&d, &mut sent, &old, "続けて").await.unwrap();

    let hold = |method: &'static str| {
        let gate = Arc::new(tokio::sync::Notify::new());
        f.agy.world.lock().unwrap().hold.insert(method, gate.clone());
        gate
    };
    let asked_so_far = f.agy.received("session/new").len();
    let start = hold("session/new");
    let starting = tokio::spawn({
        let (d, key, task) = (d.clone(), key.clone(), json!([task("調べる", "起動中")]));
        async move { delegated(&d, &key, task).await }
    });
    until(|| f.agy.received("session/new").len() > asked_so_far).await;
    let input = json!({ "type": "session.input", "requestId": "in", "sessionId": old, "text": "長く書いて" });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(input).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    writing(&d, &old).await;

    // While the one before is being stopped, a subtask ends, and the person removes the new session.
    let before = ids(&d.plugin_sessions());
    let stop = hold("session/cancel");
    let handing = tokio::spawn({
        let (d, old, id, to) = (d.clone(), old.clone(), h.id.clone(), h.candidates[0].clone());
        async move { d.answer_handoff(&old, &id, Some(to)).await }
    });
    until(|| !f.agy.received("session/cancel").is_empty()).await;
    f.agy.release();
    until(|| told(&d, &session(2)).status == SessionStatus::Idle).await;
    let now = ids(&d.plugin_sessions());
    let new: Vec<&String> = now.difference(&before).collect();
    assert_eq!(new.len(), 1, "{new:?}");
    assert!(d.remove(new[0]).await.ok);
    stop.notify_one();
    let r = handing.await.unwrap();
    assert!(!r.ok && r.error.as_ref().unwrap().contains("送れなかった"), "{r:?}");

    let mut all = HashSet::from([0, 1, 2].map(session));
    assert_eq!(ids(&started_by(&d, &old)), all);
    start.notify_one();
    let started = starting.await.unwrap();
    assert_eq!(started[0]["status"], "started", "{}", started[0]);
    all.insert(started[0]["session"].as_str().unwrap().into());
    assert_eq!(ids(&started_by(&d, &old)), all);
    let r = collected(&d, &key, json!({ "waitSeconds": 0 })).await.unwrap();
    let status = |id: String| {
        let one = r["subtasks"].as_array().unwrap().iter().find(|t| t["session"] == id);
        one.map(|t| t["status"].as_str().unwrap().to_string())
    };
    assert_eq!(
        [0, 1, 2].map(|i| status(session(i))),
        ["done", "waiting", "done"].map(|s| Some(s.to_string())),
        "{r}"
    );

    // The same question is still there to answer, and all of them go to the one that takes the work on.
    assert_eq!(asked(&d, &old).map(|a| a.id), Some(h.id.clone()));
    let r = answer(&d, &mut sent, &old, &h.id, Some(&h.candidates[0])).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(ids(&started_by(&d, r["sessionId"].as_str().unwrap())), all);
    assert!(started_by(&d, &old).is_empty());
    assert!(told(&d, &session(1)).permission_requests.is_some());
}

#[tokio::test]
async fn nothing_is_asked_about_a_session_without_the_orchestration_tools_nor_about_a_subtask() {
    let mut f = Fixture::new();
    let (d, mut sent, _, key) = commander(&mut f).await;
    let off = launch(&d, &mut sent, &f, None).await;
    let off = off["sessionId"].as_str().unwrap().to_string();
    let task = json!([{ "prompt": "調べる", "isolation": "read", "agent": "antigravity", "model": NEON }]);
    let subtask = delegated(&d, &key, task).await[0]["session"]
        .as_str()
        .unwrap()
        .to_string();
    agy_used(&d, &[(NEON_NAME, 99.0, 2)]);
    for id in [&off, &subtask] {
        assert_eq!(asked_after(&d, &mut sent, id, "続けて").await, None);
    }
    f.agy.world.lock().unwrap().spent.insert(NEON, QUOTA);
    for id in [&off, &subtask] {
        assert_eq!(asked_after(&d, &mut sent, id, "続けて").await, None);
        let to = serde_json::from_value(json!({ "agent": "antigravity", "model": CARBON })).unwrap();
        let r = answer(&d, &mut sent, id, "handoff-0", Some(&to)).await;
        assert!(r["error"].as_str().unwrap().contains("もう終わっています"), "{r}");
    }
    assert!(!f.tmp.path().join("handoffs.json").exists());
}
