// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;

use gasho_protocol::AgentKind;
use serde_json::json;

use super::profiles::{ROLES, profile, role};
use super::{Collect, Delegate, Isolation, MAX_TASKS, MAX_WAIT_SECONDS, NAMES, list};

#[test]
fn every_candidate_of_a_role_has_a_note_and_is_there_once() {
    for r in ROLES {
        assert!(!r.candidates.is_empty(), "{}", r.name);
        let once: HashSet<_> = r.candidates.iter().collect();
        assert_eq!(once.len(), r.candidates.len(), "{}", r.name);
        for (agent, model) in r.candidates {
            let p = profile(*agent, model).unwrap_or_else(|| panic!("no profile of {model}"));
            assert!(!p.tags.is_empty() && !p.note.is_empty(), "{model}");
        }
    }
    // A model whose makers say nothing of it that Gasho knows has none, and Qwen Code's are the person's own.
    assert!(profile(AgentKind::Claude, "claude-mythos-5-2").is_none());
    assert!(profile(AgentKind::Qwen, "qwen4-coder").is_none());
    assert!(role("設計・調査").is_some() && role("設計").is_none());
}

#[test]
fn the_calls_take_what_their_schemas_say_and_nothing_else() {
    let tools = list();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, NAMES);
    let tasks = &tools[1]["inputSchema"]["properties"]["tasks"];
    assert_eq!(tasks["maxItems"], json!(MAX_TASKS));
    let roles: Vec<&str> = ROLES.iter().map(|r| r.name).collect();
    assert_eq!(tasks["items"]["properties"]["role"]["enum"], json!(roles));
    let wait = &tools[2]["inputSchema"]["properties"]["waitSeconds"];
    assert_eq!(wait["maximum"], json!(MAX_WAIT_SECONDS));

    let whole = json!({ "tasks": [{ "prompt": "調べる", "isolation": "read", "name": "調査", "role": "設計・調査",
        "agent": "codex", "model": "gpt-6.3-astra", "account": "a", "effort": "high" }] });
    let mut said: Vec<&String> = whole["tasks"][0].as_object().unwrap().keys().collect();
    let mut schema: Vec<&String> = tasks["items"]["properties"].as_object().unwrap().keys().collect();
    said.sort();
    schema.sort();
    assert_eq!(said, schema);
    let d: Delegate = serde_json::from_value(whole).unwrap();
    assert_eq!(d.tasks[0].isolation, Isolation::Read);
    assert_eq!(d.tasks[0].agent, Some(AgentKind::Codex));
    for wrong in [
        json!({ "tasks": [{ "prompt": "x" }] }),
        json!({ "tasks": [{ "prompt": "x", "isolation": "none" }] }),
        // Where it runs and what it may do are not the caller's to say.
        json!({ "tasks": [{ "prompt": "x", "isolation": "read", "cwd": "/" }] }),
        json!({ "tasks": [{ "prompt": "x", "isolation": "read", "permissionMode": "bypassPermissions" }] }),
    ] {
        assert!(serde_json::from_value::<Delegate>(wrong.clone()).is_err(), "{wrong}");
    }
    let c: Collect = serde_json::from_value(json!({ "sessions": ["s"], "waitSeconds": 5 })).unwrap();
    assert_eq!((c.sessions.unwrap().len(), c.wait_seconds), (1, Some(5)));
    assert!(serde_json::from_value::<Collect>(json!({})).unwrap().sessions.is_none());
}
