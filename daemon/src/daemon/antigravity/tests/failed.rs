// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How a subtask is told whose turn ended with an error (4rtofl/Gasho.Daemon#563).
use super::*;

/// The error that Qwen Code 0.30.0 ends a turn with, seen of it with a server of its model that answers so: the reason
/// is only in `details`.
fn internal_error(details: &str) -> Value {
    json!({ "code": -32603, "message": "Internal error", "data": { "details": details } })
}

const EXHAUSTED: &str =
    "Quota exhausted: Your weekly quota has been exceeded. It will reset at 2026-12-30 09:00:00 UTC.";

/// The errors that Qwen Code 0.30.0 ends a turn with at a usage limit: seen of it, and as its code has it for its own plan.
fn limit_errors() -> [Value; 2] {
    let own = "You've used up your weekly credits.";
    [
        json!({ "code": -32603, "message": EXHAUSTED, "data": { "details": EXHAUSTED } }),
        json!({ "code": -32603, "message": own, "data": { "details": own, "subscriptionQuota": {
            "type": "subscription_quota", "memberType": "lite", "resetAt": 4_070_908_800_i64 } } }),
    ]
}

/// A daemon with Antigravity and Qwen Code, and a session that gives them work: its key.
async fn ready(f: &Fixture) -> (Arc<Daemon>, Value) {
    let (d, _sent) = f.daemon(Some(AgentStatus::Available));
    d.antigravity.load().await;
    d.qwen.load().await;
    d.refresh_qwen().await;
    let key = claude_giver(f, &d);
    (d, key)
}

fn fixture() -> Fixture {
    let mut f = Fixture::with_qwen();
    f.mcp_program = Some("/opt/gasho/current/gasho-daemon".into());
    f
}

fn assert_failed(t: &Value, why: &str, until_then: &Value) {
    assert_eq!((&t["status"], &t["reply"]), (&json!("failed"), until_then), "{t}");
    let error = t["error"].as_str().unwrap();
    assert!(error.contains("エラー") && error.contains(why), "{t}");
}

#[tokio::test]
async fn a_subtask_whose_turn_ended_with_an_error_is_told_as_failed_with_why_and_as_done_once_it_went_on() {
    const WHY: &str = "400 The model does not take this input.";
    for agent in ["antigravity", "qwen"] {
        let f = fixture();
        let (d, key) = ready(&f).await;
        f.agy.world.lock().unwrap().fails.insert(CARBON, internal_error(WHY));
        let task = json!([{ "prompt": "区切り：調べる", "isolation": "read", "agent": agent, "model": CARBON }]);
        let started = delegated(&d, &key, task).await.remove(0);
        let id = started["session"].as_str().unwrap().to_string();
        writing(&d, &id).await;
        f.agy.release();
        ended(&d, &id, "failed").await;
        let until_then = json!("書きはじめ。書きおわり。");
        assert_failed(&told(&d, &key).await, WHY, &until_then);

        // gasho-daemon starts again.
        drop(d);
        let (d, key) = ready(&f).await;
        assert_failed(&told(&d, &key).await, WHY, &until_then);
        assert_eq!(mark(&d, &id)["outcome"], "failed", "{agent}");

        f.agy.world.lock().unwrap().fails.clear();
        f.send(&d, &id, "続けて").await;
        ended(&d, &id, "done").await;
        let done = told(&d, &key).await;
        assert_eq!(done["status"], "done", "{done}");
        assert!(done["reply"].as_str().unwrap().starts_with("応答：続けて"), "{done}");
    }
}

#[tokio::test]
async fn a_subtask_whose_agent_ended_during_its_turn_is_told_as_failed_with_that() {
    let f = fixture();
    let (d, key) = ready(&f).await;
    let task = json!([{ "prompt": "区切り：調べる", "isolation": "read", "agent": "qwen", "model": CARBON }]);
    let started = delegated(&d, &key, task).await.remove(0);
    let id = started["session"].as_str().unwrap();
    writing(&d, id).await;
    f.agy.end();
    ended(&d, id, "failed").await;
    assert_failed(&told(&d, &key).await, "接続が切れました", &json!("書きはじめ。"));
}

/// Has the role "下読み" be done by Qwen Code, on CARBON and then on NEON.
fn qwen_reads(d: &Arc<Daemon>) {
    let candidates = [CARBON, NEON].map(|m| json!({ "agent": "qwen", "model": m }));
    let settings = json!({ "roles": [{ "name": "下読み", "candidates": candidates }] });
    let m = json!({ "type": "orchestration.settings", "settings": settings });
    d.on_hub_message(serde_json::from_value(m).unwrap());
}

/// Gives work to the role "下読み", and what it is told as once it has ended, with the id of the session that began it.
async fn read_by_qwen(d: &Arc<Daemon>, key: &Value) -> (String, Value) {
    let task = json!([{ "prompt": "調べる", "isolation": "read", "role": "下読み" }]);
    let started = delegated(d, key, task).await.remove(0);
    assert_eq!(
        (&started["agent"], &started["model"]),
        (&json!("qwen"), &json!(CARBON)),
        "{started}"
    );
    let id = started["session"].as_str().unwrap().to_string();
    let r = collected(d, key, json!({ "sessions": [id] })).await.unwrap();
    (id, r["subtasks"][0].clone())
}

#[tokio::test]
async fn a_subtask_that_stops_at_a_usage_limit_of_qwen_code_goes_on_on_the_next_candidate_and_fails_without_one() {
    for error in limit_errors() {
        let f = fixture();
        let (d, key) = ready(&f).await;
        qwen_reads(&d);
        let fails = |model| f.agy.world.lock().unwrap().fails.insert(model, error.clone());
        fails(CARBON);
        let (first, done) = read_by_qwen(&d, &key).await;
        assert_eq!(
            (&done["status"], &done["model"]),
            (&json!("done"), &json!(NEON)),
            "{done}"
        );
        assert_eq!(d.handed_to(&first).as_deref(), done["session"].as_str());
        let passed = &done["rerouted"][0];
        assert_eq!(passed["from"], json!({ "agent": "qwen", "model": CARBON }));
        let reason = passed["reason"].as_str().unwrap();
        assert!(
            reason.contains("Qwen Code") && reason.contains("上限に達しています"),
            "{reason}"
        );

        fails(NEON);
        let (_, failed) = read_by_qwen(&d, &key).await;
        assert_eq!(failed["status"], "failed", "{failed}");
        assert!(
            failed["error"].as_str().unwrap().contains("上限に達しています"),
            "{failed}"
        );
        ended(&d, failed["session"].as_str().unwrap(), "failed").await;
    }
}

#[tokio::test]
async fn a_subtask_on_qwen_code_that_ends_for_another_reason_than_a_usage_limit_stays_where_it_is() {
    let f = fixture();
    let (d, key) = ready(&f).await;
    qwen_reads(&d);
    let too_many = "Rate limit exceeded. Try again later.";
    let key_is_wrong = "401 Incorrect API key provided.";
    for (error, why) in [
        // Also what too many requests at a time come to.
        (json!({ "code": 429, "message": too_many }), too_many),
        (internal_error(key_is_wrong), key_is_wrong),
    ] {
        f.agy.world.lock().unwrap().fails.insert(CARBON, error);
        let (id, failed) = read_by_qwen(&d, &key).await;
        assert_failed(&failed, why, &Value::Null);
        assert_eq!((failed.get("rerouted"), d.handed_to(&id)), (None, None), "{failed}");
    }

    // What the agent says itself is its answer.
    {
        let mut w = f.agy.world.lock().unwrap();
        w.fails.clear();
        w.spent.insert(CARBON, EXHAUSTED);
    }
    let (id, done) = read_by_qwen(&d, &key).await;
    assert_eq!(
        (&done["status"], &done["reply"]),
        (&json!("done"), &json!(EXHAUSTED)),
        "{done}"
    );
    assert_eq!(d.handed_to(&id), None);
}
