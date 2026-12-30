// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The models Claude Code offers an account, from its initialize reply (4rtofl/Gasho.Epic#1159).
use gasho_protocol::{CatalogModel, EffortLevel, SessionModel};
use serde_json::{Value, json};

use super::*;

/// The `models` of Claude Code 2.1.353's initialize reply for an account of the Cyber Verification Program, as it gave
/// them on 2026-12-20 (the reply's account, commands and the rest are left out).
pub(crate) const MODELS_2_1_353: &str = r#"[
  {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)", "description": "Opus 5.5 · For complex work and everyday tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "For complex work and everyday tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "fable", "resolvedModel": "claude-fable-5-2", "displayName": "Fable 5.2", "description": "For your toughest challenges", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5", "description": "Most efficient for simpler tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5", "description": "Fastest for quick answers", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "claude-fable-5-1", "resolvedModel": "claude-fable-5-1", "displayName": "Fable 5.1", "description": "For your toughest challenges", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "claude-haiku-4-5-20251001", "resolvedModel": "claude-haiku-4-5-20251001", "displayName": "Haiku 4.5", "description": "Fastest for quick answers", "overflow": true, "supportsThinkingOff": true},
  {"value": "claude-sonnet-5", "resolvedModel": "claude-sonnet-5", "displayName": "Sonnet 5", "description": "Most efficient for simpler tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
  {"value": "claude-opus-5", "resolvedModel": "claude-opus-5", "displayName": "Opus 5", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": true},
  {"value": "claude-fable-5", "resolvedModel": "claude-fable-5", "displayName": "Fable 5", "description": "For your toughest challenges", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8", "displayName": "Opus 4.8", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": true},
  {"value": "claude-opus-4-7", "resolvedModel": "claude-opus-4-7", "displayName": "Opus 4.7", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
  {"value": "claude-opus-4-6", "resolvedModel": "claude-opus-4-6", "displayName": "Opus 4.6", "description": "For complex work and everyday tasks", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": true},
  {"value": "claude-mythos-5-2", "resolvedModel": "claude-mythos-5-2", "displayName": "Mythos 5.2", "description": "", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsFastMode": true, "supportsAutoMode": true, "supportsThinkingOff": false},
  {"value": "claude-mythos-5-1", "resolvedModel": "claude-mythos-5-1", "displayName": "Mythos 5.1", "description": "", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"], "supportsAdaptiveThinking": true, "supportsAutoMode": true, "supportsThinkingOff": false}
]"#;

/// Claude Code's line that answers gasho-daemon's initialize request with `models` (a JSON array).
pub(crate) fn reply(models: &str) -> String {
    let models: Value = serde_json::from_str(models).unwrap();
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": REQUEST_ID,
            "response": { "commands": [], "models": models, "pid": 1, "claude_code_version": "2.1.353" },
        },
    })
    .to_string()
}

/// The catalog of Claude Code 2.1.353's reply.
pub(crate) fn catalog_2_1_353() -> Vec<CatalogModel> {
    catalog_of(&reply(MODELS_2_1_353)).unwrap()
}

const ALL: [EffortLevel; 5] = [
    EffortLevel::Low,
    EffortLevel::Medium,
    EffortLevel::High,
    EffortLevel::Xhigh,
    EffortLevel::Max,
];

#[test]
fn the_models_of_claude_code_s_initialize_reply_are_the_accounts_catalog_in_its_order_mythos_among_them() {
    // What Claude Code wrote before the reply (another message) and after it changes nothing.
    let stdout = format!(
        "{}\n{}\n{}\n",
        json!({ "type": "system", "subtype": "commands_changed" }),
        reply(MODELS_2_1_353),
        json!({ "type": "system", "subtype": "commands_changed" })
    );
    let catalog = catalog_of(&stdout).unwrap();
    assert_eq!(
        catalog.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(),
        [
            "default",
            "opus",
            "fable",
            "sonnet",
            "haiku",
            "claude-fable-5-1",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-5",
            "claude-opus-5",
            "claude-fable-5",
            "claude-opus-4-8",
            "claude-opus-4-7",
            "claude-opus-4-6",
            "claude-mythos-5-2",
            "claude-mythos-5-1",
        ]
    );
    let mythos = catalog.iter().find(|m| m.value == "claude-mythos-5-2").unwrap();
    assert_eq!(
        *mythos,
        CatalogModel {
            description: None,
            display_name: "Mythos 5.2".into(),
            effort_levels: Some(ALL.to_vec()),
            fast: Some(true),
            overflow: Some(true),
            resolved_model: Some("claude-mythos-5-2".into()),
            value: "claude-mythos-5-2".into(),
        }
    );
    assert_eq!(
        catalog[0],
        CatalogModel {
            description: Some("Opus 5.5 · For complex work and everyday tasks".into()),
            display_name: "Default (recommended)".into(),
            effort_levels: Some(ALL.to_vec()),
            fast: Some(true),
            overflow: None,
            resolved_model: Some("claude-opus-5-5".into()),
            value: "default".into(),
        }
    );
    // The five of the picker are not among the other models; the ten after them are.
    assert_eq!(catalog.iter().filter(|m| m.overflow == Some(true)).count(), 10);
    // Sonnet 5.5 has no fast mode; Haiku 4.5 takes no effort; Opus 4.6 has no xhigh.
    let of = |v: &str| catalog.iter().find(|m| m.value == v).unwrap();
    assert_eq!(of("sonnet").fast, None);
    assert_eq!(of("claude-haiku-4-5-20251001").effort_levels, None);
    assert_eq!(
        of("claude-opus-4-6").effort_levels,
        Some(vec![
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::Max
        ])
    );
}

#[test]
fn a_model_of_a_family_gasho_does_not_know_is_told_as_claude_code_names_it() {
    let catalog = catalog_of(&reply(
        r#"[
          {"value": "opus", "displayName": "Opus 5.5"},
          {"value": "claude-zephyr-9-1", "resolvedModel": "claude-zephyr-9-1", "displayName": "Zephyr 9.1", "description": "New", "overflow": true, "supportsEffort": true, "supportedEffortLevels": ["low", "ultra", "max"], "supportsFastMode": false}
        ]"#,
    ))
    .unwrap();
    assert_eq!(
        catalog[1],
        CatalogModel {
            description: Some("New".into()),
            display_name: "Zephyr 9.1".into(),
            // A level Gasho does not know is left out.
            effort_levels: Some(vec![EffortLevel::Low, EffortLevel::Max]),
            fast: None,
            overflow: Some(true),
            resolved_model: Some("claude-zephyr-9-1".into()),
            value: "claude-zephyr-9-1".into(),
        }
    );
    // A model that says it takes no effort has none, whatever levels it lists.
    let catalog = catalog_of(&reply(
        r#"[{"value": "claude-x-1", "displayName": "X 1", "supportsEffort": false, "supportedEffortLevels": ["low"]}]"#,
    ))
    .unwrap();
    assert_eq!(catalog[0].effort_levels, None);
}

#[test]
fn a_reply_without_models_another_answer_or_a_failure_is_no_catalog() {
    assert_eq!(catalog_of(""), None);
    assert_eq!(catalog_of("not json\n"), None);
    assert_eq!(catalog_of(&reply("[]")), None);
    // Another request's answer.
    let other = reply(MODELS_2_1_353).replace(REQUEST_ID, "someone-else");
    assert_eq!(catalog_of(&other), None);
    // A failure.
    let failed = json!({
        "type": "control_response",
        "response": { "subtype": "error", "request_id": REQUEST_ID, "error": "not logged in" },
    });
    assert_eq!(catalog_of(&failed.to_string()), None);
    // A model without a value or a name, with a value `--model` could not take, or twice, is left out.
    let catalog = catalog_of(&reply(
        r#"[
          {"displayName": "No value"},
          {"value": "claude-a-1"},
          {"value": "-x", "displayName": "An option"},
          {"value": "a b", "displayName": "A blank"},
          {"value": "claude-b-1", "displayName": "B 1"},
          {"value": "claude-b-1", "displayName": "B 1 again"}
        ]"#,
    ))
    .unwrap();
    assert_eq!(
        catalog.iter().map(|m| m.display_name.as_str()).collect::<Vec<_>>(),
        ["B 1"]
    );
}

#[test]
fn a_model_value_is_an_alias_or_a_model_id_that_claude_code_s_model_flag_takes() {
    for ok in [
        "default",
        "opus",
        "claude-mythos-5-2",
        "claude-opus-4-6[1m]",
        "claude-haiku-4-5-20251001",
    ] {
        assert!(is_value(ok), "{ok}");
    }
    let long = "a".repeat(201);
    for no in ["", "-x", "--model", "a b", "opus\n", "opus;rm", long.as_str()] {
        assert!(!is_value(no), "{no:?}");
    }
    assert_eq!(alias(&SessionModel("opus".into())), Some("opus"));
    assert_eq!(alias(&SessionModel("default".into())), Some("default"));
    assert_eq!(alias(&SessionModel("claude-mythos-5-2".into())), None);
    assert_eq!(alias(&SessionModel("Opus".into())), None);
}

#[test]
fn the_request_is_one_line_of_initialize_and_claude_code_starts_without_hooks_mcp_servers_or_a_transcript() {
    let line = request();
    assert!(line.ends_with('\n') && line.trim_end().lines().count() == 1);
    let v: Value = serde_json::from_str(line.trim_end()).unwrap();
    assert_eq!(v["type"], "control_request");
    assert_eq!(v["request_id"], REQUEST_ID);
    assert_eq!(v["request"]["subtype"], "initialize");
    for flag in ["-p", "--no-session-persistence", "--strict-mcp-config"] {
        assert!(ARGS.contains(&flag), "{flag}");
    }
    let settings = ARGS[ARGS.iter().position(|a| *a == "--settings").unwrap() + 1];
    assert_eq!(
        serde_json::from_str::<Value>(settings).unwrap(),
        json!({ "disableAllHooks": true })
    );
}

// 4rtofl/Gasho.Daemon#507: as https://code.claude.com/docs/en/model-config and `/effort status` of Claude Code 2.1.358
// say them, with none saved.
#[test]
fn the_effort_level_of_a_model_that_none_is_asked_for_is_known_by_its_id() {
    for (model, level) in [
        ("claude-opus-5-6", Some(EffortLevel::Medium)),
        ("claude-opus-5-5[1m]", Some(EffortLevel::Medium)),
        ("claude-sonnet-6", Some(EffortLevel::Medium)),
        ("claude-fable-5-2", Some(EffortLevel::Medium)),
        ("claude-haiku-5-5", Some(EffortLevel::Medium)),
        ("claude-opus-5", Some(EffortLevel::High)),
        ("claude-opus-5-20260101", Some(EffortLevel::High)),
        ("claude-fable-5-1", Some(EffortLevel::High)),
        ("claude-sonnet-4-6", Some(EffortLevel::High)),
        ("claude-opus-4-7", Some(EffortLevel::Xhigh)),
        // Without effort levels, or not told of.
        ("claude-haiku-4-5-20251001", None),
        ("claude-mythos-5-2", None),
        ("claude-fable-6", None),
        ("qwen3-coder", None),
    ] {
        assert_eq!(default_effort(model), level, "{model}");
    }
}
