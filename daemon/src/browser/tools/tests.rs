// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

#[test]
fn each_tool_that_is_listed_is_read() {
    let names: Vec<_> = list().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, NAMES);
    for (name, args) in [
        ("browser_open", json!({ "url": "http://localhost" })),
        ("browser_read", Value::Null),
        ("browser_click", json!({ "ref": "[12]" })),
        ("browser_type", json!({ "text": "" })),
        ("browser_key", json!({ "keys": "ctrl+a" })),
        ("browser_scroll", json!({ "dy": 100, "x": 1, "y": 2 })),
        ("browser_select", json!({ "ref": 3, "options": "青" })),
        ("browser_console", json!({})),
        ("browser_screenshot", json!({ "tab": null })),
    ] {
        assert!(call_of(name, &args).is_ok(), "{name}");
    }
}

#[test]
fn a_call_that_is_wrong_is_told_so_without_what_was_typed() {
    for (name, args) in [
        ("browser_open", json!({})),
        ("browser_click", json!({})),
        ("browser_click", json!({ "ref": 1, "x": 2, "y": 3 })),
        ("browser_click", json!({ "ref": 0 })),
        ("browser_click", json!({ "ref": 1, "count": 9 })),
        ("browser_type", json!({ "text": ["secret"] })),
        ("browser_type", json!({ "text": "secret", "ref": "secret" })),
        ("browser_scroll", json!({ "dy": 0 })),
        ("browser_select", json!({ "ref": 1, "options": [1] })),
        ("browser_eval", json!({ "js": "secret" })),
    ] {
        let e = call_of(name, &args).err().unwrap_or_else(|| panic!("{name} {args}"));
        assert!(!e.contains("secret"), "{e}");
    }
    assert!(matches!(
        call_of("browser_click", &json!({ "x": 1.5, "y": "2" })),
        Ok(Call::Click { to: Place::At(x, y), count: 1, .. }) if (x, y) == (1.5, 2.0)
    ));
}

#[test]
fn a_tool_is_known_by_the_name_its_agent_calls_it() {
    assert!(is_named(Some("mcp__gasho__browser_type")));
    for other in [
        None,
        Some("browser_type"),
        Some("mcp__other__browser_type"),
        Some("mcp__gasho__screen_key"),
    ] {
        assert!(!is_named(other), "{other:?}");
    }
}
