// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::sync::Arc;

use gasho_protocol::{
    AgentKind, AgentStatus, Int, ModelOption, OrchestrationLimit, OrchestrationLimitKind, OrchestrationModel,
    SessionInfo, SessionModel, SessionParent, SessionStatus,
};
use gasho_wasm_host::core::Message;
use serde_json::{Value, json};

use super::super::Daemon;
use super::super::trial::tests::{make, make_with};
use super::collect::{State, state_by, state_of};
use super::delegate::{
    self, AgyRepos, Giver, Pick, Place, agy_repos_of, agy_version_ok, folder_name, in_git_worktree, message,
};
use super::limits::KnownLimits;
use super::{Offer, model_of};
use crate::accounts::{Agent, ApiConn, HOME};
use crate::machine::{ClaudeInfo, Models};
use crate::managed::{ManagedSession, QueuedInput};
use crate::orchestration::access::{Access, Subtask};
use crate::orchestration::limits::{self, Window};
use crate::orchestration::profiles::{Guide, Role};
use crate::orchestration::{Collect, Isolation, Task};
use crate::util::now_ms;

const SID: &str = "s-1";

fn offer(agent: AgentKind, model: &str, efforts: &[&str]) -> Offer {
    Offer {
        agent,
        model: model.into(),
        name: format!("The {model}"),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        default_effort: None,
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

/// What the tools go by with these orchestration.settings.
fn guide(settings: Value) -> Guide {
    Guide::new(serde_json::from_value(settings).unwrap())
}

/// pick, candidates and roster, with no usage limit against any model.
fn pick(task: &Task, guide: &Guide, offered: &[Offer]) -> Result<Pick, String> {
    delegate::pick(task, guide, offered, &[], &|_| None)
}

fn candidates<'a>(role: &Role, offered: &'a [Offer]) -> Vec<&'a Offer> {
    let all = super::candidates(role, offered, &|_| None);
    all.into_iter().map(|(o, _)| o).collect()
}

fn roster(guide: &Guide, offered: &[Offer]) -> Value {
    super::roster(guide, offered, &|_| None)
}

#[test]
fn a_role_is_given_to_its_first_model_that_can_be_used_now() {
    let offered = [
        offer(AgentKind::Antigravity, "gemini-4-neon", &["low", "high"]),
        offer(AgentKind::Claude, "opus", &["high"]),
        // Its model has the name of a candidate, but it is another's API.
        api("sonnet"),
    ];
    let models = |guide: &Guide, r: &str| -> Vec<String> {
        candidates(guide.role(r).unwrap(), &offered)
            .into_iter()
            .map(|o| o.model.clone())
            .collect()
    };
    let own = Guide::default();
    assert_eq!(models(&own, "設計"), ["gemini-4-neon", "opus"]);
    assert_eq!(models(&own, "設計レビュー"), ["opus", "gemini-4-neon"]);
    assert!(models(&own, "軽量作業").is_empty());

    // In the order the person set: past an agent not logged in and an account that is gone, and an API connection only
    // by its account and the model it runs.
    let set = guide(json!({ "roles": [{ "name": "実装", "candidates": [
        { "agent": "codex", "model": "gpt-6.3-astra" },
        { "agent": "claude", "account": "gone", "model": "sonnet" },
        { "agent": "claude", "model": "sonnet" },
        { "agent": "claude", "account": "api-1", "model": "sonnet" },
        { "agent": "antigravity", "model": "gemini-4-neon" },
    ] }] }));
    let first = candidates(set.role("実装").unwrap(), &offered);
    assert_eq!(first, [&offered[2], &offered[0]]);
    assert_eq!(models(&set, "設計"), models(&own, "設計"));
}

#[test]
fn the_roster_has_the_offered_models_with_what_they_are_good_at_their_effort_levels_and_roles() {
    let offered = [
        offer(AgentKind::Claude, "sonnet", &[]),
        offer(AgentKind::Codex, "gpt-6.2-sol", &["low", "high"]),
        offer(AgentKind::Qwen, "qwen4-coder", &["low"]),
        api("sonnet"),
    ];
    let r = roster(&Guide::default(), &offered);
    let models = r["models"].as_array().unwrap();
    assert_eq!(models.len(), 4);
    assert_eq!(
        (&models[0]["agent"], &models[0]["model"], &models[0]["name"]),
        (&json!("claude"), &json!("sonnet"), &json!("The sonnet"))
    );
    assert_eq!(models[0]["efforts"], json!([]));
    assert_eq!(models[0]["roles"], json!(["軽量作業"]));
    assert!(models[0]["note"].as_str().unwrap().contains("バグの修正"));
    assert_eq!(models[1]["efforts"], json!(["low", "high"]));
    assert_eq!(
        models[1]["roles"],
        json!(["コード調査", "設計", "実装", "UI・フロントエンド"])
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

    let of = |name: &str| {
        let roles = r["roles"].as_array().unwrap();
        roles.iter().find(|r| r["role"] == name).unwrap()["candidates"].clone()
    };
    assert_eq!(of("軽量作業"), json!([{ "agent": "claude", "model": "sonnet" }]));
    // With the effort level that Gasho has for a candidate alone.
    assert_eq!(
        of("設計"),
        json!([{ "agent": "codex", "model": "gpt-6.2-sol", "effort": "high" }])
    );
    // With nothing to use for a role, it says so with an empty list.
    assert_eq!(of("設計レビュー"), json!([]));
    // Until the person fixes one, the effort level is the session's to choose.
    let efforts: Vec<&Value> = r["roles"].as_array().unwrap().iter().map(|r| &r["effort"]).collect();
    assert_eq!(efforts, [&json!("recommended"); 7]);
    let levels: Vec<Option<&Value>> = r["roles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.get("recommended"))
        .collect();
    assert_eq!(levels[0], Some(&json!({ "effort": "low" })));
    assert_eq!(levels[3], Some(&json!({ "effort": "medium", "hard": "xhigh" })));
    assert_eq!(levels[5..], [None, None]);
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn the_roster_has_what_the_person_changed_and_the_rest_as_gasho_has_it() {
    let offered = [
        offer(AgentKind::Claude, "haiku", &[]),
        offer(AgentKind::Claude, "opus", &["low", "high"]),
        offer(AgentKind::Codex, "gpt-6.2-sol", &["low", "high"]),
        api("qwen"),
    ];
    let own = roster(&Guide::default(), &offered);
    let set = roster(
        &guide(json!({
            "models": [
                { "agent": "claude", "model": "haiku", "tags": ["下調べ"], "note": "うちでは下調べに使う" },
                { "agent": "claude", "account": "api-1", "model": "qwen", "tags": ["社内"], "note": "社内のモデル" },
            ],
            "roles": [
                { "name": "軽量作業", "candidates": [
                    { "agent": "claude", "account": "api-1", "model": "qwen" },
                    { "agent": "codex", "model": "gpt-6.2-sol", "effort": "low" },
                ] },
                { "name": "実装", "effort": "xhigh" },
                { "name": "コード調査", "candidates": [{ "agent": "claude", "model": "haiku" }] },
                { "name": "翻訳", "effort": "high", "candidates": [
                    { "agent": "antigravity", "model": "gemini-4-carbon" },
                    { "agent": "claude", "model": "opus", "effort": "recommended" },
                ] },
            ],
        })),
        &offered,
    );
    let role = |r: &Value, name: &str| -> Value {
        let roles = r["roles"].as_array().unwrap();
        roles.iter().find(|r| r["role"] == name).unwrap().clone()
    };
    assert_eq!(
        role(&set, "軽量作業"),
        json!({ "role": "軽量作業", "effort": "recommended", "candidates": [
            { "agent": "claude", "account": "api-1", "model": "qwen" },
            { "agent": "codex", "model": "gpt-6.2-sol", "effort": "low" },
        ] })
    );
    // Only its effort level was changed: its models are Gasho's.
    assert_eq!(role(&set, "実装")["effort"], "xhigh");
    assert_eq!(role(&set, "実装")["candidates"], role(&own, "実装")["candidates"]);
    // Only its models were changed: the effort level recommended for the work stays.
    assert_eq!(
        role(&set, "コード調査"),
        json!({ "role": "コード調査", "effort": "recommended", "recommended": { "effort": "low" }, "candidates": [
            { "agent": "claude", "model": "haiku" },
        ] })
    );
    // One of the person's own.
    assert_eq!(
        role(&set, "翻訳"),
        json!({ "role": "翻訳", "effort": "high", "candidates": [
            { "agent": "claude", "model": "opus", "effort": "recommended" },
        ] })
    );
    for name in ["設計", "設計レビュー", "コードレビュー", "UI・フロントエンド"] {
        assert_eq!(role(&set, name), role(&own, name));
    }

    let (own, set) = (&own["models"], &set["models"]);
    assert_eq!(
        (&set[0]["tags"], &set[0]["note"]),
        (&json!(["下調べ"]), &json!("うちでは下調べに使う"))
    );
    for i in [1, 2] {
        assert_eq!((&set[i]["tags"], &set[i]["note"]), (&own[i]["tags"], &own[i]["note"]));
    }
    assert_eq!(
        (&set[3]["account"], &set[3]["note"], &set[3]["roles"]),
        (&json!("api-1"), &json!("社内のモデル"), &json!(["軽量作業"]))
    );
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

// 4rtofl/Gasho.Daemon#585
#[tokio::test]
async fn while_the_person_has_switched_orchestration_off_every_call_is_refused_with_that() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    d.managed().get_mut(SID).unwrap().switched.off();
    for tool in crate::orchestration::NAMES {
        let (text, failed) = call(&d, tool).await;
        assert!(
            failed && text.contains("オーケストレーションをオフにしました"),
            "{text}"
        );
        assert!(text.contains("繰り返さず"), "{text}");
    }
    d.managed().get_mut(SID).unwrap().switched.on();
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
        offer(AgentKind::Antigravity, "gemini-4-neon", &["low", "medium", "high"]),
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
        let p = pick(&task(more.clone()), &Guide::default(), &offered).unwrap_or_else(|e| panic!("{more}: {e}"));
        assert_eq!(p.fixed, None, "{more}");
        (p.offer.model, p.effort)
    };
    let e = |s: &str| Some(s.to_string());
    // A role alone: its first candidate that can be used now.
    assert_eq!(picked(json!({ "role": "UI・フロントエンド" })), ("opus".into(), None));
    assert_eq!(
        picked(json!({ "role": "UI・フロントエンド", "agent": "antigravity", "effort": "high" })),
        ("gemini-4-neon".into(), e("high"))
    );
    // An agent and a model: that one, whatever the role says of it.
    let haiku = json!({ "agent": "claude", "model": "haiku", "role": "設計", "effort": "max" });
    // It has no effort levels: none is set.
    assert_eq!(picked(haiku), ("haiku".into(), None));
    // The nearest level below the one asked for, else the lowest.
    let neon = |effort: &str| picked(json!({ "agent": "antigravity", "model": "gemini-4-neon", "effort": effort })).1;
    assert_eq!(
        (neon("max"), neon("xhigh"), neon("low")),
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

    let refused = |more: Value| pick(&task(more.clone()), &Guide::default(), &offered).expect_err(&more.to_string());
    for (more, why) in [
        (json!({}), "role か"),
        (json!({ "agent": "claude" }), "role か"),
        (json!({ "model": "opus" }), "agent と一緒に"),
        (json!({ "agent": "codex", "model": "opus" }), "opus"),
        // Its API's model is not Claude Code's own.
        (json!({ "agent": "claude", "model": "qwen" }), "qwen"),
        (json!({ "account": "api-2" }), "api-2"),
        (json!({ "agent": "codex", "account": "api-1" }), "api-1"),
        (json!({ "role": "作文" }), "この役割はありません：作文"),
        // Also when it names its model: the role can fix its effort level.
        (json!({ "role": "作文", "agent": "claude", "model": "opus" }), "作文"),
        (json!({ "role": "軽量作業", "agent": "qwen" }), "軽量作業"),
        (json!({ "role": "実装", "effort": "ultra" }), "ultra"),
    ] {
        let e = refused(more.clone());
        assert!(e.contains(why), "{more}: {e}");
    }
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn without_an_effort_level_asked_for_or_fixed_a_model_is_given_the_one_known_as_its_own() {
    let opus = Offer {
        default_effort: Some("medium".into()),
        ..offer(AgentKind::Claude, "opus", &["low", "medium", "high"])
    };
    let offered = [opus];
    let guide = guide(json!({ "roles": [{ "name": "実装", "effort": "high" }] }));
    for (args, effort) in [
        (json!({ "agent": "claude", "model": "opus" }), "medium"),
        (json!({ "role": "UI・フロントエンド" }), "medium"),
        (json!({ "role": "UI・フロントエンド", "effort": "low" }), "low"),
        // The one recommended for the work goes before it.
        (json!({ "role": "コード調査" }), "low"),
        (json!({ "role": "実装" }), "high"),
    ] {
        let p = pick(&task(args.clone()), &guide, &offered).unwrap();
        assert_eq!(p.effort.as_deref(), Some(effort), "{args}");
    }
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn a_subtask_starts_at_the_effort_level_recommended_for_its_role_unless_another_is_asked_for_or_fixed() {
    let all = ["low", "medium", "high", "xhigh", "max"];
    let offered = [
        offer(AgentKind::Claude, "opus", &all),
        offer(AgentKind::Codex, "gpt-6.3-astra", &all),
        offer(AgentKind::Codex, "gpt-6.2-sol", &["low", "high"]),
        offer(
            AgentKind::Antigravity,
            "gemini-4-neon",
            &["low", "medium", "high", "xhigh"],
        ),
    ];
    let own = Guide::default();
    // Its models alone changed, its level fixed, and a role of the person's own.
    let set = guide(json!({ "roles": [
        { "name": "実装", "candidates": [{ "agent": "codex", "model": "gpt-6.2-sol" }] },
        { "name": "設計", "effort": "low" },
        { "name": "翻訳", "candidates": [{ "agent": "claude", "model": "opus" }] },
    ] }));
    for (guide, more, model, effort) in [
        (&own, json!({ "role": "コード調査" }), "opus", Some("low")),
        (&own, json!({ "role": "設計" }), "gemini-4-neon", Some("high")),
        (&own, json!({ "role": "設計レビュー" }), "gpt-6.3-astra", Some("medium")),
        (&own, json!({ "role": "実装" }), "opus", Some("medium")),
        (
            &own,
            json!({ "role": "コードレビュー" }),
            "gpt-6.3-astra",
            Some("medium"),
        ),
        (
            &own,
            json!({ "role": "実装", "effort": "xhigh" }),
            "opus",
            Some("xhigh"),
        ),
        // The nearest its model has.
        (&set, json!({ "role": "実装" }), "gpt-6.2-sol", Some("low")),
        (&set, json!({ "role": "設計" }), "gemini-4-neon", Some("low")),
        (&set, json!({ "role": "翻訳" }), "opus", None),
    ] {
        let p = pick(&task(more.clone()), guide, &offered).unwrap_or_else(|e| panic!("{more}: {e}"));
        assert_eq!((p.offer.model.as_str(), p.effort.as_deref()), (model, effort), "{more}");
    }
}

// 4rtofl/Gasho.Daemon#655
#[test]
fn a_subtask_starts_at_the_effort_level_gasho_has_for_the_candidate_alone_before_the_one_asked_for() {
    let all = ["low", "medium", "high", "xhigh"];
    let offered = [
        offer(AgentKind::Claude, "opus", &all),
        offer(AgentKind::Claude, "sonnet", &all),
        offer(AgentKind::Codex, "gpt-6-luna", &all),
    ];
    let own = Guide::default();
    let theirs = json!([{ "agent": "codex", "model": "gpt-6-luna" }]);
    let theirs = guide(json!({ "roles": [{ "name": "軽量作業", "candidates": theirs }] }));
    for (guide, more, model, effort, fixed) in [
        (
            &own,
            json!({ "role": "軽量作業", "agent": "codex" }),
            "gpt-6-luna",
            Some("xhigh"),
            Some("xhigh"),
        ),
        (
            &own,
            json!({ "role": "軽量作業", "agent": "codex", "effort": "low" }),
            "gpt-6-luna",
            Some("xhigh"),
            Some("xhigh"),
        ),
        (
            &own,
            json!({ "role": "設計", "effort": "low" }),
            "opus",
            Some("high"),
            Some("high"),
        ),
        // The others of the role are at its own.
        (
            &own,
            json!({ "role": "軽量作業", "effort": "medium" }),
            "sonnet",
            Some("medium"),
            None,
        ),
        // The person's candidates have none of Gasho's.
        (
            &theirs,
            json!({ "role": "軽量作業", "effort": "low" }),
            "gpt-6-luna",
            Some("low"),
            None,
        ),
    ] {
        let p = pick(&task(more.clone()), guide, &offered).unwrap_or_else(|e| panic!("{more}: {e}"));
        let level = p.fixed.map(|e| e.to_string());
        assert_eq!(
            (p.offer.model.as_str(), p.effort.as_deref(), level.as_deref()),
            (model, effort, fixed),
            "{more}"
        );
    }
}

// 4rtofl/Gasho.Daemon#655: what the person changed goes before what Gasho has.
#[test]
fn an_effort_level_the_person_sets_for_a_role_replaces_those_gasho_has_for_its_candidates() {
    let offered = [offer(
        AgentKind::Codex,
        "gpt-6-luna",
        &["low", "medium", "high", "xhigh"],
    )];
    let kept = json!([{ "agent": "codex", "model": "gpt-6-luna", "effort": "high" }]);
    for (role, level) in [
        (json!({ "name": "軽量作業", "effort": "low" }), "low"),
        // Taken back, or as Gasho has the role itself.
        (json!({ "name": "軽量作業" }), "xhigh"),
        (json!({ "name": "軽量作業", "effort": "recommended" }), "xhigh"),
        // Not one this version knows, and of another role.
        (json!({ "name": "軽量作業", "effort": "ultra" }), "xhigh"),
        (json!({ "name": "実装", "effort": "low" }), "xhigh"),
        // That of the person's own candidate goes before it.
        (
            json!({ "name": "軽量作業", "effort": "low", "candidates": kept }),
            "high",
        ),
    ] {
        let guide = guide(json!({ "roles": [role] }));
        let p = pick(&task(json!({ "role": "軽量作業" })), &guide, &offered).unwrap();
        let fixed = p.fixed.map(|e| e.to_string());
        assert_eq!(
            (p.effort.as_deref(), fixed.as_deref()),
            (Some(level), Some(level)),
            "{role}"
        );
    }
}

// 4rtofl/Gasho.Daemon#507: gasho-hub does not know the roles gasho-daemon has, so it passes one with no candidates on.
#[test]
fn a_role_without_candidates_is_told_as_one_that_no_model_can_be_used_for_and_the_others_go_on() {
    let offered = [offer(AgentKind::Claude, "opus", &["low", "high"])];
    let guide = guide(json!({ "roles": [
        { "name": "翻訳", "effort": "high" },
        { "name": "要約", "candidates": [] },
        { "name": "設計レビュー", "candidates": [] },
    ] }));
    let r = roster(&guide, &offered);
    for name in ["翻訳", "要約", "設計レビュー"] {
        let role = r["roles"].as_array().unwrap().iter().find(|r| r["role"] == name);
        assert_eq!(role.unwrap()["candidates"], json!([]), "{name}");
        let e = pick(&task(json!({ "role": name })), &guide, &offered).unwrap_err();
        assert!(e.contains(name) && e.contains("いま使えるモデルがありません"), "{e}");
    }
    let p = pick(&task(json!({ "role": "実装" })), &guide, &offered).unwrap();
    assert_eq!(p.offer.model, "opus");
    // The effort level of such a role holds for a model the call names itself.
    let named = json!({ "role": "翻訳", "agent": "claude", "model": "opus", "effort": "low" });
    let p = pick(&task(named), &guide, &offered).unwrap();
    assert_eq!(p.effort.as_deref(), Some("high"));
}

// 4rtofl/Gasho.Daemon#507
#[test]
fn an_effort_level_the_person_fixed_goes_before_the_one_asked_for_and_recommended_leaves_it_to_the_call() {
    let offered = [
        offer(AgentKind::Claude, "opus", &["low", "medium", "high", "xhigh", "max"]),
        offer(AgentKind::Claude, "haiku", &[]),
        offer(AgentKind::Codex, "gpt-6.2-sol", &["low", "medium", "high"]),
        offer(AgentKind::Antigravity, "gemini-helium", &["low", "medium", "high"]),
        offer(AgentKind::Qwen, "qwen4-coder", &["none", "low", "high"]),
    ];
    let guide = guide(json!({ "roles": [
        { "name": "実装", "effort": "xhigh" },
        { "name": "コードレビュー", "effort": "high", "candidates": [
            { "agent": "claude", "model": "opus", "effort": "recommended" },
            { "agent": "codex", "model": "gpt-6.2-sol", "effort": "max" },
            { "agent": "antigravity", "model": "gemini-helium" },
        ] },
        { "name": "軽量作業", "effort": "none", "candidates": [
            { "agent": "codex", "model": "gpt-6.2-sol" },
            { "agent": "qwen", "model": "qwen4-coder" },
            { "agent": "claude", "model": "haiku" },
        ] },
    ] }));
    // What is asked for; the level it starts at, and the one the person fixed.
    for (more, effort, fixed) in [
        (json!({ "role": "実装" }), Some("xhigh"), Some("xhigh")),
        (json!({ "role": "実装", "effort": "low" }), Some("xhigh"), Some("xhigh")),
        // The nearest its model has.
        (
            json!({ "role": "実装", "agent": "antigravity", "effort": "low" }),
            Some("high"),
            Some("xhigh"),
        ),
        // The role's also on a model the call names itself, and none without the role.
        (
            json!({ "role": "実装", "agent": "claude", "model": "opus", "effort": "low" }),
            Some("xhigh"),
            Some("xhigh"),
        ),
        (
            json!({ "agent": "claude", "model": "opus", "effort": "low" }),
            Some("low"),
            None,
        ),
        // The candidate's goes before the role's, "recommended" too.
        (json!({ "role": "コードレビュー", "effort": "low" }), Some("low"), None),
        (json!({ "role": "コードレビュー" }), Some("medium"), None),
        (
            json!({ "role": "コードレビュー", "agent": "codex", "effort": "low" }),
            Some("high"),
            Some("max"),
        ),
        (
            json!({ "role": "コードレビュー", "agent": "antigravity", "effort": "low" }),
            Some("high"),
            Some("high"),
        ),
        // Thinking off, on a model that has it, on one that can only think little, and on one without levels.
        (
            json!({ "role": "軽量作業", "agent": "qwen", "effort": "max" }),
            Some("none"),
            Some("none"),
        ),
        (
            json!({ "role": "軽量作業", "effort": "max" }),
            Some("low"),
            Some("none"),
        ),
        (json!({ "role": "軽量作業", "agent": "claude" }), None, Some("none")),
    ] {
        let p = pick(&task(more.clone()), &guide, &offered).unwrap_or_else(|e| panic!("{more}: {e}"));
        assert_eq!(
            (p.effort.as_deref(), p.fixed.map(|e| e.to_string()).as_deref()),
            (effort, fixed),
            "{more}"
        );
    }
}

// 4rtofl/Gasho.Daemon#507
#[tokio::test]
async fn the_roster_goes_by_the_settings_sent_last_until_the_gasho_server_connects_again() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let roles = async || -> Vec<String> {
        let (text, failed) = call(&d, "orchestration_roster").await;
        assert!(!failed, "{text}");
        let r: Value = serde_json::from_str(&text).unwrap();
        let roles = r["roles"].as_array().unwrap();
        roles.iter().map(|r| r["role"].as_str().unwrap().to_string()).collect()
    };
    let set = |settings: Value| {
        let m = json!({ "type": "orchestration.settings", "settings": settings });
        d.on_hub_message(serde_json::from_value(m).unwrap());
    };
    // None sent yet.
    let own = roles().await;
    assert_eq!(own.len(), 7);
    let more = json!({ "roles": [{ "name": "翻訳", "candidates": [{ "agent": "claude", "model": "opus" }] }] });
    set(more.clone());
    assert_eq!(roles().await, [own.clone(), vec!["翻訳".to_string()]].concat());
    set(json!({}));
    assert_eq!(roles().await, own);
    set(more);
    d.launch_on_ready();
    assert_eq!(roles().await, own);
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
    let worktree = |commits: bool| Place::Worktree {
        branch: "fix-1",
        commits,
    };
    for (place, says) in [
        (
            Place::Shared,
            "ファイルは変えないでください。ここは任せた側と同じフォルダーで",
        ),
        (
            Place::Other,
            "ファイルは変えないでください。ここは任せた側とは別のフォルダーで",
        ),
        (
            worktree(true),
            "ブランチ fix-1）。変更はこの中だけで行い、終わったらコミットしてください",
        ),
        (
            worktree(false),
            "ブランチ fix-1）。変更はこの中だけで行い、コミットはしないでください",
        ),
    ] {
        let m = message("!rm -rf .", place);
        assert!(
            m.starts_with("Gasho の別のセッションから") && m.ends_with("\n\n!rm -rf ."),
            "{m}"
        );
        assert!(m.contains(says), "{m}");
    }
}

// 4rtofl/Gasho.Daemon#551
#[test]
fn only_a_session_that_leaves_its_folder_without_asking_gives_subtasks_in_another() {
    let giver = |agent: AgentKind, access: Access, foreign: bool, agy_repos: AgyRepos| Giver {
        at: SessionParent {
            session_id: SID.into(),
            cwd: "/w".into(),
        },
        agent,
        access,
        foreign,
        elsewhere: false,
        agy_repos,
    };
    let all_agy = [
        AgyRepos::Allowed,
        AgyRepos::OldOrUnknownVersion,
        AgyRepos::Strict,
        AgyRepos::AskOrDenyRules,
        AgyRepos::UnreadableSettings,
    ];
    for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Antigravity] {
        for access in [Access::Read, Access::Ask, Access::Edit, Access::Auto] {
            for in_repo in [false, true] {
                for agy_repos in all_agy {
                    let leaves = access == Access::Auto
                        && (agent != AgentKind::Antigravity || (in_repo && agy_repos == AgyRepos::Allowed));
                    assert_eq!(
                        giver(agent, access, false, agy_repos).leaves_its_folder(in_repo),
                        leaves,
                        "{agent:?} {access:?} in_repo={in_repo} {agy_repos:?}"
                    );
                    // One that went on with the work of another agent's.
                    assert!(!giver(agent, access, true, agy_repos).leaves_its_folder(in_repo));
                }
            }
        }
    }
}

#[test]
fn antigravity_leaves_its_folder_for_repos_only_from_1_6_7_and_without_strict_or_ask_deny_settings() {
    for (version, ok) in [
        (Some("1.6.7"), true),
        (Some("1.6.8"), true),
        (Some("1.6.10"), true),
        (Some("1.7.0"), true),
        (Some("2.0.0"), true),
        (Some("1.6.7.1"), true),
        (Some("1.6.6"), false),
        (Some("1.5.25"), false),
        (Some("0.9.9"), false),
        (Some("1.6"), false),
        (Some("1.6.7-rc1"), false),
        (Some(""), false),
        (Some("abc"), false),
        (None, false),
    ] {
        assert_eq!(agy_version_ok(version), ok, "{version:?}");
    }

    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.json");
    // Missing settings.json uses agy's defaults, which allow work inside a git repository from 1.6.7.
    assert_eq!(agy_repos_of(Some("1.6.7"), &settings), AgyRepos::Allowed);
    assert_eq!(agy_repos_of(Some("1.6.6"), &settings), AgyRepos::OldOrUnknownVersion);
    assert_eq!(agy_repos_of(None, &settings), AgyRepos::OldOrUnknownVersion);

    for (text, expected) in [
        (r#"{}"#, AgyRepos::Allowed),
        (
            r#"{ "toolPermission": "request-review", "permissions": { "allow": ["command(ls)"], "ask": [], "deny": [] } }"#,
            AgyRepos::Allowed,
        ),
        (r#"{ "toolPermission": "always-proceed" }"#, AgyRepos::Allowed),
        (r#"{ "toolPermission": null, "permissions": null }"#, AgyRepos::Allowed),
        (r#"{ "toolPermission": "strict" }"#, AgyRepos::Strict),
        (
            r#"{ "permissions": { "ask": ["write_file(*)"] } }"#,
            AgyRepos::AskOrDenyRules,
        ),
        (
            r#"{ "permissions": { "deny": ["command(rm *)"] } }"#,
            AgyRepos::AskOrDenyRules,
        ),
        ("not json", AgyRepos::UnreadableSettings),
        ("[]", AgyRepos::UnreadableSettings),
        ("null", AgyRepos::UnreadableSettings),
        (r#"{ "toolPermission": 1 }"#, AgyRepos::UnreadableSettings),
        (r#"{ "permissions": "bad" }"#, AgyRepos::UnreadableSettings),
        (r#"{ "permissions": { "ask": "bad" } }"#, AgyRepos::UnreadableSettings),
    ] {
        std::fs::write(&settings, text).unwrap();
        assert_eq!(agy_repos_of(Some("1.6.7"), &settings), expected, "{text}");
    }
    // Unreadable settings.json (a directory or broken symlink in its place) is refused too.
    std::fs::remove_file(&settings).unwrap();
    std::fs::create_dir(&settings).unwrap();
    assert_eq!(agy_repos_of(Some("1.6.7"), &settings), AgyRepos::UnreadableSettings);
    std::fs::remove_dir(&settings).unwrap();
    std::os::unix::fs::symlink(dir.path().join("missing.json"), &settings).unwrap();
    assert_eq!(agy_repos_of(Some("1.6.7"), &settings), AgyRepos::UnreadableSettings);
}

#[tokio::test]
async fn in_git_worktree_accepts_work_trees_and_rejects_git_dirs_and_submodule_git_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let (repo, sub_src, plain) = (root.join("repo"), root.join("sub-src"), root.join("plain"));
    for d in [&repo, &sub_src, &plain] {
        std::fs::create_dir(d).unwrap();
    }
    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(cwd)
            .status()
            .unwrap();
        assert!(ok.success(), "{args:?}");
    };
    for r in [&repo, &sub_src] {
        run_git(r, &["init", "--quiet", "--initial-branch=main"]);
        run_git(r, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    }
    run_git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            &sub_src.to_string_lossy(),
            "mod",
        ],
    );
    let sub_objects = repo.join(".git/modules/mod/objects");
    let link_to_git = repo.join("link-to-git");
    std::os::unix::fs::symlink(&sub_objects, &link_to_git).unwrap();
    let link_to_plain = repo.join("link-to-plain");
    std::os::unix::fs::symlink(&plain, &link_to_plain).unwrap();

    assert!(in_git_worktree(&repo).await);
    assert!(in_git_worktree(&repo.join("mod")).await);
    assert!(!in_git_worktree(&plain).await);
    assert!(!in_git_worktree(&repo.join(".git")).await);
    assert!(!in_git_worktree(&repo.join(".git/modules/mod")).await);
    assert!(!in_git_worktree(&sub_objects).await);
    assert!(!in_git_worktree(&link_to_git).await);
    assert!(!in_git_worktree(&link_to_plain).await);
}

// 4rtofl/Gasho.Daemon#551: codex-acp takes no config of a session.
#[tokio::test]
async fn codex_is_given_another_folder_only_where_it_can_be_kept_from_the_settings_there() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    let sub = Subtask {
        access: Access::Auto,
        isolation: Isolation::Read,
        foreign: true,
        elsewhere: true,
        base: None,
        commander: false,
    };
    for codex_acp in [false, true] {
        crate::settings::set(dir.path(), crate::settings::CODEX_ACP, codex_acp).unwrap();
        let why = d.kept_from(&sub, AgentKind::Codex, dir.path()).await;
        assert_eq!(why.is_some_and(|w| w.contains("codex-acp")), codex_acp);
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
            ..Collect::default()
        };
        d.collect(SID, call).await.unwrap()["subtasks"].clone()
    };
    assert_eq!(collect(0).await, json!([{ "name": "遅い起動", "status": "working" }]));
    d.subtasks.end(number, Some(&"起動できませんでした。".to_string()));
    let failed = json!([{ "name": "遅い起動", "status": "failed", "error": "起動できませんでした。" }]);
    assert_eq!(collect(30).await, failed);
    assert_eq!(collect(30).await, json!([]));
}

/// The week of `models` (all of the plan's, or a family's), used to `percent` and reset at `resets_at`.
fn week(models: limits::Models, percent: f64, resets_at: i64) -> Window {
    Window {
        name: match &models {
            limits::Models::Family(f) => Some(f.clone()),
            _ => None,
        },
        models,
        minutes: Some(7 * 24 * 60),
        percent: Some(percent),
        resets_at: Some(resets_at),
    }
}

/// A limit of each model named: how it is under it, and when that is reset.
fn limited<'a>(
    of: &'a [(&'a str, OrchestrationLimitKind, Option<i64>)],
) -> impl Fn(&Offer) -> Option<OrchestrationLimit> + 'a {
    move |o| {
        let (_, kind, resets_at) = of.iter().find(|(m, ..)| *m == o.model)?;
        let w = Window {
            resets_at: *resets_at,
            ..week(limits::Models::All, 93.0, 0)
        };
        Some(w.told(o.agent, HOME, *kind))
    }
}

/// What the tools go by with these models for the role "実装", in their order.
fn built_on(offered: &[Offer]) -> Guide {
    let candidates: Vec<OrchestrationModel> = offered.iter().map(model_of).collect();
    guide(json!({ "roles": [{ "name": "実装", "candidates": candidates }] }))
}

// 4rtofl/Gasho.Daemon#511
#[test]
fn a_role_passes_over_the_models_under_a_usage_limit_and_says_which_and_why() {
    use OrchestrationLimitKind::{Near, Reached};
    let offered = [
        offer(AgentKind::Claude, "opus", &["low", "medium", "high"]),
        offer(AgentKind::Codex, "gpt-6.3-astra", &["medium"]),
        offer(AgentKind::Antigravity, "gemini-4-carbon", &["low"]),
        offer(AgentKind::Antigravity, "gemini-4-neon", &["high"]),
    ];
    let guide = built_on(&offered);
    let near = limited(&[("opus", Near, Some(9_000)), ("gpt-6.3-astra", Reached, Some(5_000))]);
    let role = task(json!({ "role": "実装" }));
    let p = delegate::pick(&role, &guide, &offered, &[], &near).unwrap();
    // At the effort level of its own nearest to the one recommended for the work.
    assert_eq!(
        (p.offer.model.as_str(), p.effort.as_deref()),
        ("gemini-4-carbon", Some("low"))
    );
    let passed: Vec<_> = p.rerouted.iter().map(|r| (r.from.clone(), r.limit.kind)).collect();
    assert_eq!(
        passed,
        [(model_of(&offered[0]), Near), (model_of(&offered[1]), Reached)]
    );
    assert_eq!(p.limit, None);

    // The candidates of the agent that the call names, and the first free one: nothing was passed over.
    let of_agy = task(json!({ "role": "実装", "agent": "antigravity" }));
    let p = delegate::pick(&of_agy, &guide, &offered, &[], &near).unwrap();
    assert_eq!((p.offer.model.as_str(), p.rerouted.len()), ("gemini-4-carbon", 0));

    // Those it was given to already are not tried again.
    let tried: Vec<OrchestrationModel> = [&offered[0], &offered[2]].map(model_of).into();
    let p = delegate::pick(&role, &guide, &offered, &tried, &near).unwrap();
    assert_eq!(p.offer.model, "gemini-4-neon");
    let passed: Vec<&str> = p.rerouted.iter().map(|r| r.from.model.as_str()).collect();
    assert_eq!(passed, ["gpt-6.3-astra"]);

    // The roster says it of each role's candidates.
    let r = super::roster(&guide, &offered, &near);
    let told = &r["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["role"] == "実装")
        .unwrap()["candidates"];
    assert!(told[0]["limit"].as_str().unwrap().contains("93%"), "{told}");
    assert!(
        told[1]["limit"].as_str().unwrap().contains("上限に達しています"),
        "{told}"
    );
    assert!(told[2].get("limit").is_none(), "{told}");
}

#[test]
fn with_every_model_of_a_role_under_a_limit_the_one_reset_first_is_told_with_when() {
    use OrchestrationLimitKind::{Near, Reached};
    let offered = [
        offer(AgentKind::Claude, "opus", &[]),
        offer(AgentKind::Antigravity, "gemini-4-carbon", &[]),
        offer(AgentKind::Antigravity, "gemini-4-neon", &[]),
    ];
    let role = task(json!({ "role": "実装" }));
    let refused = |limits: &[(&str, OrchestrationLimitKind, Option<i64>)]| {
        delegate::pick(&role, &built_on(&offered), &offered, &[], &limited(limits)).unwrap_err()
    };
    let (first, later) = (1_790_000_000_000, 1_790_100_000_000);
    let e = refused(&[
        ("opus", Near, Some(later)),
        ("gemini-4-carbon", Reached, None),
        ("gemini-4-neon", Reached, Some(first)),
    ]);
    let when = limits::local_time(first).unwrap();
    assert!(
        e.contains(&format!(
            "いちばん早くリセットされるのは Antigravity の gemini-4-neon（{when}）"
        )),
        "{e}"
    );
    // Why each is not used.
    assert!(
        e.contains("93%") && e.contains("Claude Code の opus：") && e.contains("gemini-4-carbon："),
        "{e}"
    );
    let e = refused(&["opus", "gemini-4-carbon", "gemini-4-neon"].map(|m| (m, Reached, None)));
    assert!(e.contains("分かりません"), "{e}");
}

#[test]
fn a_model_the_call_names_is_not_changed_for_another_and_its_limit_is_told() {
    use OrchestrationLimitKind::{Near, Reached};
    let offered = [
        offer(AgentKind::Claude, "opus", &[]),
        offer(AgentKind::Antigravity, "gemini-4-carbon", &[]),
    ];
    for more in [
        json!({ "agent": "claude", "model": "opus" }),
        json!({ "agent": "claude", "model": "opus", "role": "実装" }),
    ] {
        let asked = task(more.clone());
        let on = |kind| {
            let limits = [("opus", kind, Some(1_790_000_000_000))];
            delegate::pick(&asked, &Guide::default(), &offered, &[], &limited(&limits))
        };
        // Near it, it can still do the work.
        let p = on(Near).unwrap();
        assert_eq!((p.offer.model.as_str(), p.rerouted.len()), ("opus", 0), "{more}");
        assert_eq!(p.limit.map(|l| l.kind), Some(Near), "{more}");
        let e = on(Reached).unwrap_err();
        assert!(
            e.contains("上限に達しています（リセット：") && e.contains("ほかのモデルには替えていません"),
            "{more}: {e}"
        );
    }
}

#[test]
fn what_is_known_of_a_plan_holds_until_it_is_reset_or_old_and_nothing_known_is_nothing_against_it() {
    const MIN: i64 = 60_000;
    let known = KnownLimits::default();
    let plan = (Agent::Claude, HOME.to_string());
    let on = |model: &str, from: i64, now: i64| known.on(&plan, model, model, from, now).map(|l| (l.kind, l.percent));
    assert_eq!(on("opus", 90, 0), None);

    let opus = || limits::Models::Family("Opus".into());
    known.told(plan.clone(), vec![week(opus(), 93.0, 1000 * MIN)], 0);
    let near = Some((OrchestrationLimitKind::Near, Some(93.0)));
    assert_eq!(on("opus", 90, MIN), near);
    // By the share the person set, of another model, and of another account.
    assert_eq!(on("opus", 94, MIN), None);
    assert_eq!(on("sonnet", 90, MIN), None);
    let other = (Agent::Claude, "acc-2".to_string());
    assert_eq!(known.on(&other, "opus", "opus", 90, MIN), None);
    // Read too long ago to go by; and reset since.
    assert_eq!(on("opus", 90, 6 * MIN), None);
    known.told(plan.clone(), vec![week(opus(), 93.0, 2 * MIN)], 0);
    assert_eq!((on("opus", 90, MIN), on("opus", 90, 2 * MIN)), (near, None));

    // One that a session stopped at: whatever was read since, until it is reset.
    known.stopped_at(plan.clone(), week(opus(), 100.0, 60 * MIN), 0);
    known.told(plan.clone(), Vec::new(), 58 * MIN);
    assert_eq!(
        on("opus", 90, 59 * MIN).map(|l| l.0),
        Some(OrchestrationLimitKind::Reached)
    );
    assert_eq!(on("opus", 90, 60 * MIN), None);
    // For an hour when nothing tells when that is.
    let untold = Window {
        resets_at: None,
        ..week(opus(), 100.0, 0)
    };
    known.stopped_at(plan.clone(), untold, 100 * MIN);
    assert!(on("opus", 90, 159 * MIN).is_some());
    assert_eq!(on("opus", 90, 160 * MIN), None);
}

#[test]
fn a_window_read_as_used_up_is_one_that_is_reached_and_goes_before_those_that_are_near() {
    const MIN: i64 = 60_000;
    let known = KnownLimits::default();
    let plan = (Agent::Claude, HOME.to_string());
    let all = || limits::Models::All;
    let on = |windows: Vec<Window>| {
        known.told(plan.clone(), windows, 0);
        let l = known.on(&plan, "opus", "opus", 90, MIN)?;
        Some((l.kind, l.resets_at.map(|t| t.0)))
    };
    let reached = |at: i64| Some((OrchestrationLimitKind::Reached, Some(at)));
    let near = |at: i64| Some((OrchestrationLimitKind::Near, Some(at)));
    assert_eq!(on(vec![week(all(), 99.9, 60 * MIN)]), near(60 * MIN));
    assert_eq!(on(vec![week(all(), 100.0, 60 * MIN)]), reached(60 * MIN));
    // Though the one that is near is reset later; and of two that are reached, the one reset last.
    let spent = week(all(), 100.0, 60 * MIN);
    assert_eq!(on(vec![spent.clone(), week(all(), 95.0, 900 * MIN)]), reached(60 * MIN));
    assert_eq!(on(vec![spent, week(all(), 100.0, 900 * MIN)]), reached(900 * MIN));
}

#[test]
fn a_plan_is_read_again_only_after_a_while_also_when_it_did_not_answer() {
    const MIN: i64 = 60_000;
    let known = KnownLimits::default();
    let plan = |a: Agent| (a, HOME.to_string());
    let (claude, agy) = (plan(Agent::Claude), plan(Agent::Antigravity));
    let due = |now: i64| known.due(vec![claude.clone(), agy.clone(), claude.clone()], now);
    let start = 1_790_000_000_000;
    assert_eq!(due(start), [claude.clone(), agy.clone()]);
    assert!(due(start + MIN).is_empty());
    // The screen read one of them meanwhile.
    known.told(claude.clone(), Vec::new(), start + 4 * MIN);
    assert_eq!(due(start + 5 * MIN), std::slice::from_ref(&agy));
    assert_eq!(due(start + 9 * MIN), std::slice::from_ref(&claude));
}

#[tokio::test]
async fn what_a_turn_of_claude_code_stopped_at_is_read_from_its_transcript_also_when_that_is_written_late() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let info = crate::daemon::new_session_for_tests(SID, "/work");
    d.state.lock().unwrap().tracked.insert(SID.into(), info);
    let project = dir
        .path()
        .join("claude-dir/projects")
        .join(crate::history::project_dir_name("/work"));
    std::fs::create_dir_all(&project).unwrap();
    let file = project.join(format!("{SID}.jsonl"));
    let user = json!({ "type": "user", "message": { "role": "user", "content": "調べて" } });
    std::fs::write(&file, format!("{user}\n")).unwrap();
    assert_eq!(d.limit_hit(SID, false).await, None);

    let error = |more: Value| {
        let mut v = json!({ "type": "assistant", "isApiErrorMessage": true, "error": "rate_limit",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "API Error: Request rejected (429)" }] } });
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        format!("{user}\n{v}\n")
    };
    // The hook is run before the line is there.
    let reads = tokio::spawn({
        let d = d.clone();
        async move { d.limit_hit(SID, true).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let limit = json!({ "apiError": "usage_limit_reached", "apiErrorParams": { "rate_limit_info": {
        "status": "rejected", "resetsAt": 1_790_000_000, "rateLimitType": "five_hour" } } });
    std::fs::write(&file, error(limit)).unwrap();
    assert_eq!(reads.await.unwrap().unwrap().resets_at, Some(1_790_000_000_000));

    // Too many requests at a time: a failure like any other.
    std::fs::write(&file, error(json!({}))).unwrap();
    assert_eq!(d.limit_hit(SID, true).await, None);
}

// 4rtofl/Gasho.Daemon#563: the error was told as its answer.
#[tokio::test]
async fn a_turn_of_claude_code_that_ended_with_an_error_has_failed_with_what_it_had_said_until_the_next_one_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let info = crate::daemon::new_session_for_tests(SID, "/work");
    d.state.lock().unwrap().tracked.insert(SID.into(), info.clone());
    let project = dir
        .path()
        .join("claude-dir/projects")
        .join(crate::history::project_dir_name("/work"));
    std::fs::create_dir_all(&project).unwrap();
    let file = project.join(format!("{SID}.jsonl"));
    let line = |role: &str, text: &str| json!({ "type": role, "message": { "role": role, "content": [{ "type": "text", "text": text }] } });
    let user = line("user", "調べて");
    let begun = line("assistant", "途中まで調べました。");
    let mut error = line("assistant", "API Error: 529 Overloaded");
    error["isApiErrorMessage"] = json!(true);
    let ends = async |lines: &[&Value]| {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&file, text).unwrap();
        d.state_at_end(&info).await
    };
    for (lines, until_then) in [
        (&[&user, &error][..], None),
        (&[&user, &begun, &error], Some("途中まで調べました。")),
    ] {
        let State::Cut(why, reply) = ends(lines).await else {
            panic!("it failed: {lines:?}");
        };
        assert!(why.contains("API Error: 529 Overloaded"), "{why}");
        assert_eq!(reply.as_deref(), until_then);
    }

    let (next, end) = (line("user", "続けて"), line("assistant", "調べおわりました。"));
    let done = State::Done("調べおわりました。".into());
    assert_eq!(ends(&[&user, &begun, &error, &next, &end]).await, done);
}

/// A subtask of the session SID, on Claude Code.
const CHILD: &str = "s-2";

/// Another one.
const OTHER: &str = "s-3";

/// The subtask `id` of the session SID, on Claude Code, is in this status.
fn child_is(d: &Arc<Daemon>, id: &str, status: SessionStatus) {
    let mut m = ManagedSession::new(id, &format!("t-{id}"), 2, "/work", "調査");
    m.launched_by = Some(SessionParent {
        session_id: SID.into(),
        cwd: "/work".into(),
    });
    m.subtask = Some(Subtask {
        access: Access::Ask,
        isolation: Isolation::Read,
        foreign: false,
        elsewhere: false,
        base: None,
        commander: false,
    });
    d.managed().add(m);
    let mut info = crate::daemon::new_session_for_tests(id, "/work");
    info.status = status;
    d.state.lock().unwrap().tracked.insert(id.into(), info);
}

/// Has CHILD end its turn with these lines in its transcript.
fn child_said(d: &Arc<Daemon>, dir: &std::path::Path, lines: &[Value]) {
    child_wrote(dir, lines);
    child_is(d, CHILD, SessionStatus::Idle);
}

/// The transcript of CHILD has these lines.
fn child_wrote(dir: &std::path::Path, lines: &[Value]) {
    let project = dir
        .join("claude-dir/projects")
        .join(crate::history::project_dir_name("/work"));
    std::fs::create_dir_all(&project).unwrap();
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(project.join(format!("{CHILD}.jsonl")), text).unwrap();
}

/// The Claude Code of CHILD, which is this process, wrote that it is in `status` at `at`. The daemon has not read it: its
/// session stays as child_is made it.
fn child_state(d: &Arc<Daemon>, dir: &std::path::Path, status: &str, at: i64) {
    let pid = i64::from(std::process::id());
    d.managed().get_mut(CHILD).unwrap().pid = Int(pid);
    let sessions = dir.join("claude-dir/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let state = json!({ "pid": pid, "sessionId": CHILD, "status": status, "statusUpdatedAt": at });
    std::fs::write(sessions.join(format!("{pid}.json")), state.to_string()).unwrap();
}

/// An input begins to be typed into CHILD at `at`, as what `gasho-daemon session send` sends.
fn sent_to_child(d: &Arc<Daemon>, at: i64) -> QueuedInput {
    let input = QueuedInput {
        text: "指摘を直して".into(),
        typing_at: Some(Int(at)),
        ..QueuedInput::default()
    };
    let mut m = d.managed();
    m.enqueue(CHILD, input);
    m.next(CHILD, false).unwrap()
}

fn line(role: &str, block: Value) -> Value {
    json!({ "type": role, "message": { "role": role, "content": [block] } })
}

/// A turn of Claude Code that says something, uses a tool, and then says `last`.
fn turn_ending_with(last: &str) -> Vec<Value> {
    let text = |role: &str, text: &str| line(role, json!({ "type": "text", "text": text }));
    vec![
        text("user", "調べて"),
        text("assistant", "入口から読みます。"),
        line(
            "assistant",
            json!({ "type": "tool_use", "id": "t1", "name": "Read", "input": {} }),
        ),
        line(
            "user",
            json!({ "type": "tool_result", "tool_use_id": "t1", "content": "fn main() {}" }),
        ),
        text("assistant", last),
    ]
}

/// A text of `n` characters, no part of which is in it twice.
fn long(n: usize) -> String {
    let parts: String = (0..n).map(|i| format!("{i:05}、")).collect();
    parts.chars().take(n).collect()
}

/// orchestration_collect with `arguments`, by the session SID.
async fn collected(d: &Arc<Daemon>, arguments: Value) -> Result<Value, String> {
    d.collect(SID, serde_json::from_value(arguments).unwrap()).await
}

/// The same, on CHILD alone: what is told of it.
async fn told_of_child(d: &Arc<Daemon>, arguments: Value) -> Value {
    let r = collected(d, arguments).await.unwrap();
    assert_eq!(r["subtasks"].as_array().unwrap().len(), 1, "{r}");
    r["subtasks"][0].clone()
}

/// The arguments that what is told of a subtask says to read its reply on with; none once it was read to its end.
fn reads_on(t: &Value) -> Option<Value> {
    let said = t.get("replyCut")?.as_str().unwrap();
    let (from, to) = (said.find('{').expect(said), said.rfind('}').expect(said));
    Some(serde_json::from_str(&said[from..=to]).expect(said))
}

/// The whole reply of CHILD, of which `first` was told, by the calls that each answer says.
async fn read_whole(d: &Arc<Daemon>, first: &Value) -> String {
    let mut next = reads_on(first);
    let until = next.as_ref().unwrap()["replyFrom"].as_u64().unwrap() as usize;
    let mut whole: String = first["reply"].as_str().unwrap().chars().take(until).collect();
    while let Some(call) = next {
        assert_eq!(call["sessions"], json!([CHILD]), "{call}");
        let t = told_of_child(d, call).await;
        assert_eq!(t["status"], first["status"]);
        let more = t["reply"].as_str().unwrap();
        assert!(!more.is_empty());
        whole.push_str(more);
        next = reads_on(&t);
    }
    whole
}

// 4rtofl/Gasho.Daemon#622: until its status told of the new turn, it was told as done with the reply of the one before.
#[tokio::test]
async fn a_subtask_on_claude_code_is_told_as_working_from_when_it_is_sent_more_until_that_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let mut said = turn_ending_with("実装しました。");
    child_said(&d, dir.path(), &said);
    let wrote = |status: &str, at: i64| child_state(&d, dir.path(), status, at);
    wrote("idle", now_ms() - 120_000);
    let told = async || {
        let t = told_of_child(&d, json!({ "waitSeconds": 0 })).await;
        (t["status"].clone(), t["reply"].clone())
    };
    let done = |reply: &str| (json!("done"), json!(reply));
    let working = (json!("working"), Value::Null);
    let typed = |at: i64| sent_to_child(&d, at);
    assert_eq!(told().await, done("実装しました。"));

    // What begins no turn (/rename) does not keep it at work for long.
    typed(now_ms() - 60_000);
    d.managed().typed(CHILD);
    assert_eq!(told().await, done("実装しました。"));

    typed(now_ms());
    assert_eq!(told().await, working, "while it is typed");
    d.managed().typed(CHILD);
    assert_eq!(told().await, working, "before the turn tells of itself");

    let text = |role: &str, text: &str| line(role, json!({ "type": "text", "text": text }));
    wrote("busy", now_ms());
    said.extend([text("user", "指摘を直して"), text("assistant", "直しはじめます。")]);
    child_wrote(dir.path(), &said);
    assert_eq!(told().await, working, "on the way");

    said.push(text("assistant", "直しました。"));
    child_wrote(dir.path(), &said);
    wrote("idle", now_ms());
    assert_eq!(told().await, done("直しました。"));
}

#[tokio::test]
async fn a_subtask_on_claude_code_sent_more_is_told_as_waiting_for_the_person_and_as_it_was_once_that_is_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    child_said(&d, dir.path(), &turn_ending_with("実装しました。"));
    let told = async || told_of_child(&d, json!({ "waitSeconds": 0 })).await;
    let is_now = |status: SessionStatus| d.state.lock().unwrap().tracked.get_mut(CHILD).unwrap().status = status;

    child_state(&d, dir.path(), "waiting", now_ms());
    sent_to_child(&d, now_ms());
    d.managed().typed(CHILD);
    is_now(SessionStatus::Waiting);
    let t = told().await;
    assert_eq!(t["status"], "waiting", "{t}");

    // It could not be typed, and waits to be typed again until the person takes it back.
    is_now(SessionStatus::Idle);
    child_state(&d, dir.path(), "idle", now_ms() - 120_000);
    let input = sent_to_child(&d, now_ms());
    d.managed().unshift(CHILD, input);
    let t = told().await;
    assert_eq!(t["status"], "working", "{t}");
    assert_eq!(d.managed().drop_where(CHILD, |_| true), 1);
    let t = told().await;
    assert_eq!(
        (&t["status"], &t["reply"]),
        (&json!("done"), &json!("実装しました。")),
        "{t}"
    );
}

// 4rtofl/Gasho.Daemon#571: it began with what was said on the way, its own beginning was left out, and the answer said
// to call again as it had been called.
#[tokio::test]
async fn a_long_reply_is_told_with_its_beginning_and_its_end_and_is_read_whole_by_the_calls_the_answers_say() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let whole = long(30_000);
    child_said(&d, dir.path(), &turn_ending_with(&whole));

    let first = told_of_child(&d, json!({ "sessions": [CHILD] })).await;
    assert_eq!(first["status"], "done", "{first}");
    let reply = first["reply"].as_str().unwrap();
    let begins: String = whole.chars().take(1_000).collect();
    let ends: String = whole.chars().skip(29_000).collect();
    assert!(reply.starts_with(&begins) && reply.ends_with(&ends), "{reply}");
    assert!(reply.contains("18000 文字を省いています"), "{reply}");
    let cut = first["replyCut"].as_str().unwrap();
    assert!(!cut.contains("長く読めます"), "{cut}");
    assert!(read_whole(&d, &first).await == whole);
}

#[tokio::test]
async fn a_reply_no_longer_than_an_answer_has_room_for_is_told_as_it_is_without_what_was_said_on_the_way() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    for reply in ["入口は main.rs です。\n\n- 1 つめ\n- 2 つめ".to_string(), long(12_000)] {
        child_said(&d, dir.path(), &turn_ending_with(&reply));
        let t = told_of_child(&d, json!({})).await;
        assert_eq!((&t["status"], t.get("replyCut")), (&json!("done"), None), "{t}");
        assert!(t["reply"] == json!(reply), "{t}");
    }
}

#[tokio::test]
async fn a_turn_that_ended_with_an_error_is_told_with_all_that_was_said_in_it_and_that_is_read_whole_too() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let mut error = line(
        "assistant",
        json!({ "type": "text", "text": "API Error: 529 Overloaded" }),
    );
    error["isApiErrorMessage"] = json!(true);
    for last in ["途中まで調べました。".to_string(), long(20_000)] {
        let mut lines = turn_ending_with(&last);
        lines.push(error.clone());
        child_said(&d, dir.path(), &lines);
        let t = told_of_child(&d, json!({})).await;
        assert_eq!(t["status"], "failed", "{t}");
        assert!(t["error"].as_str().unwrap().contains("529 Overloaded"), "{t}");
        let until_then = format!("入口から読みます。\n\n{last}");
        if last.chars().count() < 12_000 {
            assert_eq!((&t["reply"], t.get("replyCut")), (&json!(until_then), None));
        } else {
            assert!(read_whole(&d, &t).await == until_then);
        }
    }
}

#[tokio::test]
async fn a_reply_is_read_on_of_one_subtask_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    child_said(&d, dir.path(), &turn_ending_with("調べました。"));
    for arguments in [
        json!({ "replyFrom": 1 }),
        json!({ "replyFrom": 1, "sessions": [] }),
        json!({ "replyFrom": 1, "sessions": [CHILD, "s-3"] }),
    ] {
        let e = collected(&d, arguments.clone()).await.unwrap_err();
        assert!(e.contains("1 つだけ"), "{arguments}: {e}");
    }
}

/// How CHILD and OTHER go, and what CHILD answered, as orchestration_collect tells them; and whether that took as long
/// as the 2 seconds that `arguments` have it wait.
async fn both_told(d: &Arc<Daemon>, arguments: Value) -> (Value, bool) {
    let began = std::time::Instant::now();
    let r = collected(d, arguments).await.unwrap();
    let waited = began.elapsed() >= std::time::Duration::from_secs(2);
    let of = |id: &str| {
        let mut all = r["subtasks"].as_array().unwrap().iter();
        all.find(|t| t["session"] == id).expect(id).clone()
    };
    let (child, other) = (of(CHILD), of(OTHER));
    (json!([child["status"], child["reply"], other["status"]]), waited)
}

// 4rtofl/Gasho.Daemon#572
#[tokio::test]
async fn waiting_for_any_the_answer_comes_as_one_ends_with_its_reply_while_the_other_still_works() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    child_is(&d, CHILD, SessionStatus::Busy);
    child_is(&d, OTHER, SessionStatus::Busy);
    let waiting = tokio::spawn({
        let d = d.clone();
        async move { both_told(&d, json!({ "waitFor": "any", "sessions": [CHILD, OTHER] })).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());
    child_said(&d, dir.path(), &turn_ending_with("調べました。"));
    // Long before the time that it waits at most is up.
    let told = tokio::time::timeout(std::time::Duration::from_secs(30), waiting).await;
    let (told, _) = told.expect("as one ended").unwrap();
    assert_eq!(told, json!(["done", "調べました。", "working"]));
}

#[tokio::test]
async fn with_one_that_has_ended_only_a_call_that_waits_for_any_is_answered_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    child_said(&d, dir.path(), &turn_ending_with("調べました。"));
    child_is(&d, OTHER, SessionStatus::Busy);
    let told = json!(["done", "調べました。", "working"]);
    for (arguments, waits) in [
        (json!({ "waitSeconds": 2, "waitFor": "any" }), false),
        (json!({ "waitSeconds": 2, "waitFor": "all" }), true),
        (json!({ "waitSeconds": 2 }), true),
    ] {
        assert_eq!(
            both_told(&d, arguments.clone()).await,
            (told.clone(), waits),
            "{arguments}"
        );
    }
}

#[tokio::test]
async fn waiting_for_any_the_answer_comes_when_the_time_is_up_with_none_ended_and_at_once_when_one_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    child_is(&d, CHILD, SessionStatus::Busy);
    for (other, status, waits) in [
        (SessionStatus::Busy, "working", true),
        (SessionStatus::Waiting, "waiting", false),
    ] {
        child_is(&d, OTHER, other);
        let told = both_told(&d, json!({ "waitSeconds": 2, "waitFor": "any" })).await;
        assert_eq!(told, (json!(["working", null, status]), waits));
    }
}

#[tokio::test]
async fn waiting_for_any_one_that_could_not_start_is_told_while_another_is_still_starting() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    session(&d, true);
    let number = d.subtasks.begin(SID, "起動できない");
    d.subtasks.begin(SID, "遅い起動");
    d.subtasks.end(number, Some(&"起動できませんでした。".to_string()));
    let call = json!({ "waitFor": "any" });
    let told = tokio::time::timeout(std::time::Duration::from_secs(30), collected(&d, call)).await;
    assert_eq!(
        told.expect("at once").unwrap()["subtasks"],
        json!([
            { "name": "起動できない", "status": "failed", "error": "起動できませんでした。" },
            { "name": "遅い起動", "status": "working" },
        ])
    );
}
