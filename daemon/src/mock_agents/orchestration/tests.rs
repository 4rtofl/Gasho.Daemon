// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::testing::{COLLECTED, GIVEN, answers};
use super::*;
use crate::mock_agents::scenario::{Step, all};
use crate::mock_agents::screen::{ScreenEnv, call, no_tools_text, of_server, refused_text};
use crate::senju::tools::text_answer;

fn called(answer: &Value) -> Called {
    Called { answer: answer.clone() }
}

// What the scenarios leave out, the mock fills in from the answers before, as an agent would.
#[test]
fn a_turn_gives_its_subtasks_to_the_agents_there_are_in_turn_and_waits_for_those_it_gave() {
    let [roster, delegated, collected] = answers();
    let mut turn = Giving::default();
    let tasks = json!({ "tasks": [
        { "prompt": "一", "isolation": "read" },
        { "prompt": "二", "isolation": "read" },
        { "prompt": "三", "isolation": "read" },
        { "prompt": "四", "isolation": "read", "role": "実装" },
    ] });
    // Nothing is known yet: as the scenario says it.
    assert_eq!(turn.input(DELEGATE, tasks.clone()), tasks);
    assert_eq!(turn.input(COLLECT, json!({})), json!({}));

    turn.heard(ROSTER, &called(&roster));
    let given = turn.input(DELEGATE, tasks);
    let to = |i: usize| (given["tasks"][i]["agent"].clone(), given["tasks"][i]["model"].clone());
    assert_eq!(to(0), (json!("claude"), json!("opus")));
    assert_eq!(to(1), (json!("codex"), json!("gpt-mock")));
    assert_eq!(to(2), to(0));
    // One that names its role is left to it.
    assert_eq!(to(3), (Value::Null, Value::Null));

    turn.heard(DELEGATE, &called(&delegated));
    assert_eq!(turn.told("任せた：\n{subtasks}"), format!("任せた：\n{GIVEN}"));
    assert_eq!(turn.input(COLLECT, json!({})), json!({ "sessions": ["s-1", "s-2"] }));
    turn.heard(COLLECT, &called(&collected));
    assert_eq!(turn.told("{subtasks}"), COLLECTED);
}

// gasho-daemon does not tell that Qwen Code stopped at a usage limit (4rtofl/Gasho.Daemon#554): with every agent there,
// the subtask that is to fail at one goes to another.
#[test]
fn with_every_agent_there_the_work_that_stops_at_a_usage_limit_does_not_go_to_qwen_code() {
    let models = ["claude", "codex", "antigravity", "qwen"].map(|a| json!({ "agent": a, "model": "m" }));
    let mut turn = Giving::default();
    turn.heard(
        ROSTER,
        &called(&text_answer(json!({ "models": models }).to_string(), false)),
    );
    let steps = &all().get("orchestrate-mixed").unwrap().steps;
    let given = steps.iter().find_map(|s| match s {
        Step::Call { tool, input, .. } if tool == DELEGATE => Some(turn.input(tool, input.clone())),
        _ => None,
    });
    let given = given.unwrap();
    let mut tasks = given["tasks"].as_array().unwrap().iter();
    let limited = tasks.find(|t| t["name"] == "上限で止まる作業").unwrap();
    assert_eq!(limited["agent"], "antigravity");
}

// One still starting has no id to ask for: a collect that named the others would leave it out.
#[test]
fn a_turn_with_a_subtask_still_starting_waits_for_all_it_gave() {
    let started = json!({ "session": "s-1", "name": "一", "status": "started" });
    let failed = json!({ "name": "二", "status": "failed", "error": "起動できない" });
    let starting = json!({ "name": "三", "status": "starting" });
    let answer = |tasks: Value| called(&text_answer(json!({ "tasks": tasks }).to_string(), false));
    let mut turn = Giving::default();
    turn.heard(DELEGATE, &answer(json!([started, failed])));
    assert_eq!(turn.input(COLLECT, json!({})), json!({ "sessions": ["s-1"] }));
    turn.heard(DELEGATE, &answer(json!([started, failed, starting])));
    assert_eq!(turn.input(COLLECT, json!({})), json!({}));
}

#[test]
fn a_subtask_is_told_in_a_line_with_what_it_changed_or_why_it_did_not_start() {
    let line = |t: Value| lines(&[t]);
    assert_eq!(
        line(
            json!({ "name": "fix", "agent": "codex", "model": "m", "status": "done", "reply": "直しました。\n\n終わり",
                     "changes": { "branch": "fix-1a2b3c", "commits": [], "diffStat": [], "uncommitted": ["?? a.png"] } })
        ),
        "- fix（codex・m）：完了「直しました。 終わり」。ブランチ `fix-1a2b3c`、コミットしていない変更 1 件"
    );
    // Cut in the middle of what the reply quotes: the branch after it is quoted still.
    let long = format!("{}`docs/mock-agents.md` を見ました。", "あ".repeat(REPLY_SHOWN - 5));
    let told = line(json!({ "name": "fix", "status": "done", "reply": long, "changes": { "branch": "fix-1a2b3c" } }));
    assert!(told.ends_with("docs/…」。ブランチ `fix-1a2b3c`"), "{told}");
    assert_eq!(told.matches('`').count(), 2);
    assert_eq!(
        line(json!({ "name": "fix", "status": "failed", "error": "git のリポジトリではない" })),
        "- fix：失敗（git のリポジトリではない）"
    );
    assert_eq!(
        line(json!({ "name": "fix", "agent": "codex", "model": null, "status": "working" })),
        "- fix（codex）：作業中"
    );
    assert_eq!(lines(&[]), "- サブタスクはありません");
}

#[test]
fn a_step_names_an_orchestration_tool_with_an_input_it_takes() {
    let task = json!({ "prompt": "p", "isolation": "read" });
    assert!(check(ROSTER, &json!({})).is_ok());
    assert!(check(DELEGATE, &json!({ "tasks": [task] })).is_ok());
    assert!(check(COLLECT, &json!({ "waitSeconds": 1 })).is_ok());
    assert!(check(ROSTER, &json!({ "a": 1 })).is_err());
    assert!(check(DELEGATE, &json!({})).is_err());
    assert!(check(DELEGATE, &json!({ "tasks": [{ "prompt": "p" }] })).is_err());
    assert!(check(COLLECT, &json!({ "wait": 1 })).is_err());
    assert!(check("screen_screenshot", &json!({})).is_err());
}

// A session has the screen tools, the orchestration tools or both, by its --tools: one is not called for the other.
#[test]
fn a_session_calls_only_the_tools_it_was_given() {
    let of = |tools: &str| {
        of_server(&json!({ "args": ["mcp", "--tools", tools],
                           "env": { "GASHO_SCREEN_KEY": "k", "GASHO_SCREEN_SOCKET": "/s/none.sock" } }))
    };
    let env = |screen, orchestration| ScreenEnv {
        key: "k".into(),
        socket: "/s/none.sock".into(),
        screen,
        orchestration,
    };
    assert_eq!(of("visuals,steps"), None);
    assert_eq!(of("visuals,steps,orchestration"), Some(env(false, true)));
    assert_eq!(of("visuals,steps,screen,orchestration"), Some(env(true, true)));
    assert_eq!(call(Some(&env(true, false)), ROSTER, &json!({})), None);
    assert_eq!(call(Some(&env(false, true)), "screen_devices", &json!({})), None);
    assert_eq!(no_tools_text(ROSTER, None), NO_TOOLS_TEXT);
    assert_eq!(refused_text(DELEGATE), REFUSED_TEXT);
    assert_ne!(refused_text("screen_click"), REFUSED_TEXT);
}
