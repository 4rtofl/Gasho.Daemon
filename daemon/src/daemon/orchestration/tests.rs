// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::sync::Arc;

use gasho_protocol::{AgentKind, AgentStatus, Int, ModelOption, SessionInfo, SessionModel};
use gasho_wasm_host::core::Message;
use serde_json::{Value, json};

use super::super::Daemon;
use super::super::trial::tests::{make, make_with};
use super::collect::{State, state_by, state_of};
use super::delegate::{folder_name, message, pick};
use super::{Offer, candidates, roster};
use crate::accounts::{ApiConn, HOME};
use crate::machine::{ClaudeInfo, Models};
use crate::managed::ManagedSession;
use crate::orchestration::profiles::role;
use crate::orchestration::{Collect, Task};

const SID: &str = "s-1";

fn offer(agent: AgentKind, model: &str, efforts: &[&str]) -> Offer {
    Offer {
        agent,
        model: model.into(),
        name: format!("The {model}"),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        account: None,
    }
}

/// An API connection of Claude Code's that runs `model`.
fn api(model: &str) -> Offer {
    Offer {
        account: Some("api-1".into()),
        ..offer(AgentKind::Claude, model, &[])
    }
}

#[test]
fn a_role_is_given_to_its_first_model_that_can_be_used_now() {
    let offered = [
        offer(AgentKind::Antigravity, "gemini-4-carbon", &["low", "high"]),
        offer(AgentKind::Claude, "opus", &["high"]),
        // Its model has the name of a candidate, but it is another's API.
        api("fable"),
    ];
    let models = |r: &str| -> Vec<String> {
        candidates(role(r).unwrap(), &offered)
            .into_iter()
            .map(|o| o.model.clone())
            .collect()
    };
    assert_eq!(models("設計・調査"), ["gemini-4-carbon", "opus"]);
    assert_eq!(models("実装"), ["opus", "gemini-4-carbon"]);
    assert!(models("軽量作業").is_empty());
}

#[test]
fn the_roster_has_the_offered_models_with_what_they_are_good_at_their_effort_levels_and_roles() {
    let offered = [
        offer(AgentKind::Claude, "haiku", &[]),
        offer(AgentKind::Codex, "gpt-6.2-sol", &["low", "high"]),
        offer(AgentKind::Qwen, "qwen4-coder", &["low"]),
        api("haiku"),
    ];
    let r = roster(&offered);
    let models = r["models"].as_array().unwrap();
    assert_eq!(models.len(), 4);
    assert_eq!(
        (&models[0]["agent"], &models[0]["model"], &models[0]["name"]),
        (&json!("claude"), &json!("haiku"), &json!("The haiku"))
    );
    assert_eq!(models[0]["efforts"], json!([]));
    assert_eq!(models[0]["roles"], json!(["軽量作業"]));
    assert!(models[0]["note"].as_str().unwrap().contains("安い"));
    assert_eq!(models[1]["efforts"], json!(["low", "high"]));
    assert_eq!(
        models[1]["roles"],
        json!(["設計・調査", "実装", "レビュー・検証", "軽量作業"])
    );
    // A model Gasho knows nothing of: listed, with no guess about it.
    assert_eq!(
        models[2],
        json!({ "agent": "qwen", "model": "qwen4-coder", "name": "The qwen4-coder", "efforts": ["low"], "roles": [] })
    );
    // An API connection is named by its account; the model behind it is not taken for the maker's.
    assert_eq!(models[3]["account"], "api-1");
    assert!(models[3].get("note").is_none());
    assert_eq!(models[3]["roles"], json!([]));

    let light = r["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["role"] == "軽量作業")
        .unwrap();
    assert_eq!(
        light["candidates"],
        json!([{ "agent": "claude", "model": "haiku" }, { "agent": "codex", "model": "gpt-6.2-sol" }])
    );
    // With nothing to use for a role, it says so with an empty list.
    let ui = r["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["role"] == "UI・フロントエンド")
        .unwrap();
    assert_eq!(ui["candidates"], json!([]));
}

/// The answer to a call of `tool` with the key "k": its text, and whether it is an error.
async fn call(d: &Arc<Daemon>, tool: &str) -> (String, bool) {
    let req = json!({ "op": "orchestration.call", "key": "k", "tool": tool, "arguments": {} });
    let r = d.on_control(crate::control::parse_request(&req).unwrap()).await;
    assert_eq!(r["ok"], true, "{r}");
    (
        r["result"]["content"][0]["text"].as_str().unwrap().to_string(),
        r["result"]["isError"] == json!(true),
    )
}

/// The models the roster gives: (the agent, the model).
async fn rostered(d: &Arc<Daemon>) -> Vec<(String, String)> {
    let (text, failed) = call(d, "orchestration_roster").await;
    assert!(!failed, "{text}");
    let r: Value = serde_json::from_str(&text).unwrap();
    let s = |v: &Value| v.as_str().unwrap().to_string();
    r["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (s(&m["agent"]), s(&m["model"])))
        .collect()
}

/// The session SID of Claude Code with the key "k", started with the orchestration tools or not.
fn session(d: &Arc<Daemon>, orchestration: bool) {
    let mut m = ManagedSession::new(SID, "t-1", 1, "/work", "作業");
    m.orchestration = orchestration;
    d.managed().add(m);
    d.bind_screen_key("k", SID);
}

fn claude(status: AgentStatus, plan: &str) -> Option<ClaudeInfo> {
    Some(ClaudeInfo {
        status,
        subscription_type: Some(plan.into()),
        version: Some("2.1.358".into()),
    })
}

#[tokio::test]
async fn only_a_session_started_with_the_orchestration_tools_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    // A key that names no session.
    assert!(call(&d, "orchestration_roster").await.1);
    // The key of a session without them, which it has for the screen tools: its agent can read it and call the socket.
    session(&d, false);
    let (text, failed) = call(&d, "orchestration_roster").await;
    assert!(
        failed && text.contains("オーケストレーションを使う設定で始まっていません"),
        "{text}"
    );
    d.managed().get_mut(SID).unwrap().orchestration = true;
    assert!(!call(&d, "orchestration_roster").await.1);
}

#[tokio::test]
async fn the_models_of_claude_code_are_offered_while_it_is_logged_in_here() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    // Nothing found yet.
    assert!(rostered(&d).await.is_empty());

    // Its account's list not read yet: the /model picker's names, without Fable on the plan that has not it.
    {
        let mut s = d.state.lock().unwrap();
        s.can_launch = true;
        s.claude = claude(AgentStatus::Available, "pro");
        let option = |id: &str| ModelOption {
            id: SessionModel(id.into()),
            name: id.into(),
        };
        s.models = Some(Models {
            at: Int(1),
            options: vec![option("fable"), option("opus")],
        });
    }
    let of = |models: &[&str]| -> Vec<(String, String)> {
        models.iter().map(|m| ("claude".to_string(), m.to_string())).collect()
    };
    assert_eq!(rostered(&d).await, of(&["opus"]));

    // Read: its account's models, but the one that stands for another of them.
    let catalog = crate::model_catalog::tests::catalog_2_1_353();
    let own: Vec<&str> = catalog
        .iter()
        .map(|m| m.value.as_str())
        .filter(|m| *m != "default")
        .collect();
    d.accounts.set_catalog_for_tests(HOME, Some(catalog.clone()));
    assert_eq!(rostered(&d).await, of(&own));

    // An API connection runs with a key of its own: also while Claude Code is logged out.
    let conn = ApiConn::checked("Local", "https://api.example.com/anthropic", "qwen", None).unwrap();
    d.accounts.add_api(conn, "sk-gasho-test-key-not-real").await.unwrap();
    d.state.lock().unwrap().claude = claude(AgentStatus::LoginRequired, "pro");
    assert_eq!(rostered(&d).await, of(&["qwen"]));
    // Not installed: nothing of it.
    d.state.lock().unwrap().claude = None;
    assert!(rostered(&d).await.is_empty());
}

// Right after gasho-daemon starts, the first look at Claude Code may still be under way.
#[tokio::test]
async fn the_models_of_claude_code_are_read_for_the_roster_when_they_are_not_known_yet() {
    use crate::model_catalog::tests::{MODELS_2_1_353, catalog_2_1_353, reply};
    let dir = tempfile::tempdir().unwrap();
    let (bin, answer) = (dir.path().join("claude"), dir.path().join("models.jsonl"));
    std::fs::write(&answer, format!("{}\n", reply(MODELS_2_1_353))).unwrap();
    crate::util::write_program(
        &bin,
        &format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n\"auth status\") echo '{{\"loggedIn\":true,\"email\":\"a@example.com\",\"subscriptionType\":\"max\"}}';;\n\"-p --input-format\") read -r line; cat '{}';;\nesac\n",
            answer.display()
        ),
    );
    let (d, _sent) = make_with(dir.path(), |c| c.claude_bin = bin.to_string_lossy().into_owned());
    session(&d, true);
    d.accounts.refresh(crate::accounts::Agent::Claude).await;
    {
        let mut s = d.state.lock().unwrap();
        s.can_launch = true;
        s.claude = claude(AgentStatus::Available, "max");
    }
    assert_eq!(d.accounts.catalog(HOME), None);
    let own: Vec<(String, String)> = catalog_2_1_353()
        .into_iter()
        .filter(|m| m.value != "default")
        .map(|m| ("claude".into(), m.value))
        .collect();
    assert_eq!(rostered(&d).await, own);
}

fn task(more: Value) -> Task {
    let mut t = json!({ "prompt": "x", "isolation": "read" });
    t.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(t).unwrap()
}

#[test]
fn a_subtask_runs_on_the_first_model_of_its_role_or_on_the_one_it_names_at_the_nearest_effort_level() {
    let offered = [
        offer(AgentKind::Antigravity, "gemini-4-carbon", &["low", "medium", "high"]),
        offer(AgentKind::Claude, "opus", &["low", "medium", "high", "xhigh", "max"]),
        offer(AgentKind::Claude, "haiku", &[]),
        offer(
            AgentKind::Codex,
            "gpt-6.2-sol",
            &["minimal", "medium", "xhigh", "ultra"],
        ),
        api("qwen"),
    ];
    let picked = |more: Value| {
        let p = pick(&task(more.clone()), &offered).unwrap_or_else(|e| panic!("{more}: {e}"));
        (p.offer.model, p.effort)
    };
    let e = |s: &str| Some(s.to_string());
    // A role alone: its first candidate that can be used now.
    assert_eq!(
        picked(json!({ "role": "設計・調査" })),
        ("gemini-4-carbon".into(), None)
    );
    assert_eq!(
        picked(json!({ "role": "設計・調査", "agent": "claude", "effort": "high" })),
        ("opus".into(), e("high"))
    );
    // An agent and a model: that one, whatever the role says of it.
    let haiku = json!({ "agent": "claude", "model": "haiku", "role": "設計・調査", "effort": "max" });
    // It has no effort levels: none is set.
    assert_eq!(picked(haiku), ("haiku".into(), None));
    // The nearest level below the one asked for, else the lowest.
    let carbon =
        |effort: &str| picked(json!({ "agent": "antigravity", "model": "gemini-4-carbon", "effort": effort })).1;
    assert_eq!(
        (carbon("max"), carbon("xhigh"), carbon("low")),
        (e("high"), e("high"), e("low"))
    );
    let sol = |effort: &str| picked(json!({ "agent": "codex", "model": "gpt-6.2-sol", "effort": effort })).1;
    assert_eq!(
        (sol("max"), sol("high"), sol("low")),
        (e("xhigh"), e("medium"), e("minimal"))
    );
    // An API connection, by its account.
    assert_eq!(
        picked(json!({ "account": "api-1", "effort": "high" })),
        ("qwen".into(), None)
    );

    let refused = |more: Value| pick(&task(more.clone()), &offered).expect_err(&more.to_string());
    for (more, why) in [
        (json!({}), "role か"),
        (json!({ "agent": "claude" }), "role か"),
        (json!({ "model": "opus" }), "agent と一緒に"),
        (json!({ "agent": "codex", "model": "opus" }), "opus"),
        // Its API's model is not Claude Code's own.
        (json!({ "agent": "claude", "model": "qwen" }), "qwen"),
        (json!({ "account": "api-2" }), "api-2"),
        (json!({ "agent": "codex", "account": "api-1" }), "api-1"),
        (json!({ "role": "作文" }), "作文"),
        (json!({ "role": "軽量作業", "agent": "qwen" }), "軽量作業"),
        (json!({ "role": "実装", "effort": "ultra" }), "ultra"),
    ] {
        let e = refused(more.clone());
        assert!(e.contains(why), "{more}: {e}");
    }
}

#[test]
fn a_subtasks_worktree_has_a_name_that_git_and_every_file_system_take_and_its_message_is_no_command() {
    for (name, start) in [
        ("Fix the parser!", "fix-the-parser-"),
        ("../../etc/passwd", "etc-passwd-"),
        ("--force", "force-"),
        ("画面の部品", "subtask-"),
        ("", "subtask-"),
    ] {
        let n = folder_name(name);
        assert!(n.starts_with(start), "{n}");
        assert!(n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'), "{n}");
        assert_ne!(n, folder_name(name));
    }
    assert!(folder_name(&"long ".repeat(40)).len() < 60);
    for (branch, commits, says) in [
        (None, false, "ファイルは変えないでください"),
        (
            Some("fix-1"),
            true,
            "ブランチ fix-1）。変更はこの中だけで行い、終わったらコミットしてください",
        ),
        (
            Some("fix-1"),
            false,
            "ブランチ fix-1）。変更はこの中だけで行い、コミットはしないでください",
        ),
    ] {
        let m = message("!rm -rf .", branch, commits);
        assert!(
            m.starts_with("Gasho の別のセッションから") && m.ends_with("\n\n!rm -rf ."),
            "{m}"
        );
        assert!(m.contains(says), "{m}");
    }
}

#[test]
fn how_a_subtask_goes_is_told_by_what_it_asks_its_status_and_what_was_said_last() {
    let info = |more: Value| -> SessionInfo {
        let mut i = json!({ "sessionId": "c", "cwd": "/w", "status": "idle", "prLinks": [], "rcMode": "none" });
        i.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(i).unwrap()
    };
    let waits = |s: &str| Some(State::Waiting(s.into()));
    let request = |more: Value| {
        let mut r = json!({ "id": "p", "toolName": "Bash", "input": "{}", "at": 1 });
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        json!({ "status": "waiting", "permissionRequests": [r] })
    };
    for (more, state) in [
        (json!({}), None),
        (json!({ "status": "busy" }), Some(State::Working)),
        (json!({ "status": "unknown" }), Some(State::Working)),
        // An input not typed yet, and a turn that goes on by itself.
        (json!({ "pendingInputs": 1 }), Some(State::Working)),
        (
            json!({ "awaiting": { "for": "CI", "then": "直す", "at": 1 } }),
            Some(State::Working),
        ),
        (
            json!({ "status": "waiting", "waitingFor": "input needed" }),
            waits("input needed"),
        ),
        (
            request(json!({ "summary": "cargo test" })),
            waits("Bash を使う許可を求めています：cargo test"),
        ),
        (request(json!({ "plan": "1. 直す" })), waits("計画の承認を求めています")),
        (
            request(
                json!({ "questions": [{ "question": "どちらにしますか？", "header": "h", "multiSelect": false, "options": [] }] }),
            ),
            waits("質問：どちらにしますか？"),
        ),
    ] {
        assert_eq!(state_of(&info(more.clone())), state, "{more}");
    }

    let said = |roles: &[&str]| -> Vec<Message> {
        roles
            .iter()
            .map(|r| Message {
                role: r.to_string(),
                text: format!("{r} の発言"),
                ..Message::default()
            })
            .collect()
    };
    let done = State::Done("assistant の発言".into());
    assert_eq!(state_by(&said(&["user", "assistant"]), 0, 1_000_000), done);
    // Its turn may be about to start; after a while it has stopped.
    for roles in [&[][..], &["user"], &["user", "assistant", "user"]] {
        assert_eq!(state_by(&said(roles), 990_000, 1_000_000), State::Working);
        assert!(matches!(state_by(&said(roles), 900_000, 1_000_000), State::Failed(_)));
    }
}

#[tokio::test]
async fn a_subtask_that_failed_after_its_call_was_answered_is_told_once_by_the_next_collect() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let number = d.subtasks.begin(SID, "遅い起動");
    d.subtasks.begin("another", "ほかのセッションの");
    let collect = async |wait: u64| {
        let call = Collect {
            sessions: None,
            wait_seconds: Some(wait),
        };
        d.collect(SID, call).await.unwrap()["subtasks"].clone()
    };
    assert_eq!(collect(0).await, json!([{ "name": "遅い起動", "status": "working" }]));
    d.subtasks.end(number, Some(&"起動できませんでした。".to_string()));
    let failed = json!([{ "name": "遅い起動", "status": "failed", "error": "起動できませんでした。" }]);
    assert_eq!(collect(30).await, failed);
    assert_eq!(collect(30).await, json!([]));
}
