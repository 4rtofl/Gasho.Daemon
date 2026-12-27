// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_protocol::{OrchestrationLimit, TranscriptEntry};
use gasho_wasm_host::core::Message;
use serde_json::{Value, json};

use super::{Given, Story, last_steps};
use crate::launch::MAX_INPUT;
use crate::util::js_len;

fn limit() -> OrchestrationLimit {
    serde_json::from_value(json!({
        "agent": "claude", "account": "home", "window": { "minutes": 300 }, "kind": "reached",
    }))
    .unwrap()
}

fn said(role: &str, text: &str) -> Message {
    Message {
        id: None,
        role: role.into(),
        text: text.into(),
        at: None,
    }
}

fn given(n: usize, state: &str, branch: Option<&str>) -> Given {
    Given {
        id: format!("s-{n}"),
        name: format!("作業 {n}"),
        on: "Codex の gpt-6.2-sol".into(),
        state: state.into(),
        branch: branch.map(String::from),
    }
}

// 4rtofl/Gasho.Daemon#512
#[test]
fn the_new_session_is_told_what_the_work_is_for_its_steps_its_subtasks_and_what_was_said_last() {
    let text = Story {
        name: "入口の直し".into(),
        limit: limit(),
        goal: Some("入口を直してほしい".into()),
        steps: Some(json!({ "steps": [
            { "title": "調べる", "status": "completed" },
            { "title": "直す", "status": "in_progress" },
            { "title": "試す", "status": "pending" },
        ] })),
        subtasks: vec![
            given(1, "返答を終えている", None),
            given(2, "作業中", Some("fix-1a2b3c")),
        ],
        said: vec![said("user", "続けて"), said("assistant", "2 つ任せました")],
    }
    .told();
    // No agent takes it for a command.
    assert!(text.starts_with("Gasho からの引き継ぎです。"), "{text}");
    let mut at = 0;
    for part in [
        "「入口の直し」",
        "Claude Code の 5 時間の利用枠の上限に達しています",
        "## 当初の目的",
        "入口を直してほしい",
        "## 工程",
        "- 終わった：調べる\n- 作業中：直す\n- これから：試す",
        "## 任せてあるサブタスク",
        "- 「作業 2」（Codex の gpt-6.2-sol）：作業中。ブランチ fix-1a2b3c。ID s-2",
        "- 「作業 1」（Codex の gpt-6.2-sol）：返答を終えている。ID s-1",
        "orchestration_collect",
        "## 直近のやりとり",
        "### 利用者\n\n続けて\n\n### 前のセッション\n\n2 つ任せました",
    ] {
        let found = text[at..].find(part);
        at += found.unwrap_or_else(|| panic!("{part} is not there, or not in its place: {text}"));
    }
}

#[test]
fn what_is_not_known_is_said_so_and_a_long_conversation_fits_in_one_input() {
    let none = Story {
        name: "x".into(),
        limit: limit(),
        goal: None,
        steps: None,
        subtasks: Vec::new(),
        said: Vec::new(),
    }
    .told();
    assert_eq!(none.matches("（記録がありません）").count(), 3, "{none}");
    assert_eq!(none.matches("（ありません）").count(), 1, "{none}");

    let long = |c: &str| c.repeat(30_000);
    let steps: Vec<Value> = (0..100)
        .map(|n| json!({ "title": format!("{n}{}", "工".repeat(100)), "status": "pending" }))
        .collect();
    let text = Story {
        name: "名".repeat(60),
        limit: limit(),
        goal: Some(format!("はじめの指示{}", long("目"))),
        steps: Some(json!({ "steps": steps })),
        subtasks: (0..200).map(|n| given(n, "作業中", Some("a-branch"))).collect(),
        said: vec![
            said("user", &long("古")),
            said("assistant", &long("前")),
            said("user", &format!("最後の指示{}", long("😀"))),
            said("assistant", &format!("{}これが結論です", long("途"))),
        ],
    }
    .told();
    assert!(js_len(&text) < MAX_INPUT, "{}", js_len(&text));
    // The start of what the person said, the end of what the agent came to, and the newest subtasks.
    for part in [
        "はじめの指示",
        "最後の指示",
        "これが結論です",
        "「作業 199」",
        "- ほか ",
    ] {
        assert!(text.contains(part), "{part}");
    }
    assert!(!text.contains("「作業 0」"));
}

#[test]
fn the_steps_are_those_of_the_last_list_that_was_taken() {
    let entry = |name: &str, input: Value| -> TranscriptEntry {
        serde_json::from_value(json!({ "uuid": "u", "role": "assistant", "blocks": [
            { "type": "tool_use", "name": name, "input": input.to_string() },
        ] }))
        .unwrap()
    };
    let steps = |title: &str| json!({ "steps": [{ "title": title, "status": "in_progress" }] });
    for name in ["mcp__gasho__set_steps", "mcp_gasho_set_steps"] {
        let entries = [
            entry(name, steps("はじめ")),
            entry(name, steps("いま")),
            // Refused, and another's tool of that name.
            entry(name, json!({ "steps": [] })),
            entry("mcp__other__set_steps", steps("よそ")),
        ];
        assert_eq!(last_steps(&entries), Some(steps("いま")), "{name}");
    }
    assert_eq!(last_steps(&[entry("Bash", json!({ "command": "ls" }))]), None);
}
