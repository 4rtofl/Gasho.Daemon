// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the screens are told of the sessions of subtasks: SessionInfo.subtask (daemon/orchestration/mark.rs;
// 4rtofl/Gasho.Daemon#554).
use super::*;

/// Presses "止める" of the screen in the session `id`.
async fn stop(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, id: &str) {
    let m = json!({ "type": "session.interrupt", "requestId": "stop", "sessionId": id });
    let r = ask(d, sent, &mut Vec::new(), serde_json::from_value(m).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
}

#[tokio::test]
async fn the_sessions_of_subtasks_are_marked_with_the_ids_given_for_them_and_no_other_session_is() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    repository(&f);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let tasks = json!([
        { "prompt": "区切り：調べる", "isolation": "read", "role": "コード調査" },
        { "prompt": "区切り：直す", "isolation": "worktree", "name": "fix", "role": "実装" },
    ]);
    for t in delegated(&d, &key, tasks).await {
        let id = t["session"].as_str().unwrap();
        assert_eq!(mark(&d, id), json!({ "firstSessionId": id }), "{t}");
    }
    // One that it starts with `gasho-daemon session launch` is the work of a person's session, as it is itself.
    let launch = json!({ "op": "session.launch", "cwd": f.folder, "agent": "antigravity", "launchedBy": parent });
    let r = d.on_control(launch).await;
    let launched = r["sessionId"].as_str().unwrap();
    assert_eq!(started_by(&d, &parent).len(), 3, "{r}");
    for id in [parent.as_str(), launched] {
        assert_eq!(mark(&d, id), Value::Null);
    }
}

#[tokio::test]
async fn a_subtask_is_marked_with_how_its_turn_ended_as_collect_tells_it_until_the_next_one_starts() {
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    d.refresh_qwen().await;
    let key = claude_giver(&f, &d);
    let collects = async |id: &str| {
        let r = collected(&d, &key, json!({ "sessions": [id] })).await.unwrap();
        r["subtasks"][0]["status"].clone()
    };
    for agent in ["antigravity", "qwen"] {
        let given = async |prompt: &str| {
            let task = json!([{ "prompt": prompt, "isolation": "read", "agent": agent, "model": CARBON }]);
            let started = delegated(&d, &key, task).await.remove(0);
            assert_eq!(started["status"], "started", "{started}");
            started["session"].as_str().unwrap().to_string()
        };
        let asks = async |id: &str| until(|| told_of(&d, id).permission_requests.is_some()).await;
        let goes_on = |id: &str| assert_eq!(mark(&d, id), json!({ "firstSessionId": id }), "{agent}");

        // It ends its turn, and the next one.
        let done = given("区切り：調べる").await;
        for next in [Some("区切り：続けて"), None] {
            writing(&d, &done).await;
            goes_on(&done);
            f.agy.release();
            ended(&d, &done, "done").await;
            assert_eq!(collects(&done).await, "done");
            if let Some(next) = next {
                f.send(&d, &done, next).await;
            }
        }

        // It waits for the person, who refuses.
        let refused = given("権限が要ること").await;
        asks(&refused).await;
        goes_on(&refused);
        refuse(&d, &mut sent, &refused).await;
        ended(&d, &refused, "failed").await;
        assert_eq!(collects(&refused).await, "failed");

        // The person stops it before it said a word, and one that had begun its answer.
        let silent = given("権限が要ること").await;
        asks(&silent).await;
        stop(&d, &mut sent, &silent).await;
        ended(&d, &silent, "failed").await;
        assert_eq!(collects(&silent).await, "failed");
        let cut = given("長く調べる").await;
        writing(&d, &cut).await;
        stop(&d, &mut sent, &cut).await;
        ended(&d, &cut, "failed").await;
        assert_eq!(collects(&cut).await, "failed");
        // …and then has it go on.
        f.send(&d, &cut, "区切り：続けて").await;
        writing(&d, &cut).await;
        goes_on(&cut);
        f.agy.release();
        ended(&d, &cut, "done").await;
    }
}

#[tokio::test]
async fn the_sessions_a_subtask_went_through_are_marked_with_the_first_and_with_the_one_that_goes_on() {
    const HYDROGEN: &str = "gemini-4-hydrogen";
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    f.agy
        .world
        .lock()
        .unwrap()
        .spent
        .extend([(CARBON, QUOTA), (NEON, QUOTA)]);
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let candidates = [CARBON, NEON, HYDROGEN].map(|m| json!({ "agent": "antigravity", "model": m }));
    let settings = json!({ "roles": [{ "name": "下読み", "candidates": candidates }] });
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(m).unwrap());
    let (parent, key) = giver(&f, &d, &mut sent).await;
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "下読み" }]);
    let given = delegated(&d, &key, task).await;
    let first = given[0]["session"].as_str().unwrap();
    until(|| started_by(&d, &parent).len() == 3).await;
    until(|| {
        d.handed_to(first)
            .is_some_and(|now| mark(&d, &now)["outcome"] == "done")
    })
    .await;
    let last = d.handed_to(first).unwrap();
    let marks = |d: &Arc<Daemon>| {
        for s in started_by(d, &parent) {
            let expected = if s.session_id == last {
                json!({ "firstSessionId": first, "outcome": "done" })
            } else {
                json!({ "firstSessionId": first, "replacedBy": last })
            };
            assert_eq!(mark(d, &s.session_id), expected);
        }
    };
    marks(&d);

    // gasho-daemon starts again.
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    assert_eq!(started_by(&d, &parent).len(), 3);
    marks(&d);
}

#[tokio::test]
async fn a_subtask_is_told_as_given_by_the_session_that_gave_it_once_that_has_another_id_after_clear() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    let key = claude_giver(&f, &d);
    let given = delegated(
        &d,
        &key,
        json!([{ "prompt": "調べる", "isolation": "read", "role": "コード調査" }]),
    )
    .await;
    let id = given[0]["session"].as_str().unwrap();
    ended(&d, id, "done").await;
    assert!(d.managed().rekey("claude-1", "claude-2"));
    assert_eq!(told_of(&d, id).launched_by.unwrap().session_id, "claude-2");
    assert_eq!(mark(&d, id), json!({ "firstSessionId": id, "outcome": "done" }));
}

// 4rtofl/Gasho.Daemon#651: the Gassho mode of a session asked for on the screen is its own.
#[tokio::test]
async fn a_subtask_is_not_in_the_gassho_mode_of_the_session_that_gives_it() {
    let mut f = Fixture::new();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    let (d, mut sent) = f.daemon(Some(AgentStatus::Available));
    let launch = json!({ "type": "session.launch", "requestId": "giver", "cwd": f.folder, "agent": "antigravity", "orchestration": true, "gasshoMode": true });
    let r = ask(&d, &mut sent, &mut Vec::new(), serde_json::from_value(launch).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    let giver = r["sessionId"].as_str().unwrap().to_string();
    let prompts_of = |id: &str| -> Vec<String> {
        let all = f.agy.received("session/prompt");
        let own = all.iter().filter(|p| p["params"]["sessionId"] == id);
        own.map(|p| p["params"]["prompt"].to_string()).collect()
    };
    let noted = |p: &String| p.contains("gassho-mode");
    said_to_mock(&d, &mut sent, &giver, "任せて").await;
    assert!(prompts_of(&giver).iter().all(noted));
    let key = f.agy.received("session/new").last().unwrap()["params"]["mcpServers"][0]["env"][0]["value"].clone();
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "実装" }]);
    let given = delegated(&d, &key, task).await;
    assert_eq!(given[0]["status"], "started", "{}", given[0]);
    let child = given[0]["session"].as_str().unwrap();
    super::ended(&d, child, "done").await;
    let told = prompts_of(child);
    assert!(!told.is_empty() && !told.iter().any(noted), "{told:?}");
}
