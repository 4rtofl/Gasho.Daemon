// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_protocol::PluginHostToHub;
use serde_json::{Value, json};

use super::*;

/// What goes for the message `m`, and what the log says.
fn sent(m: Value) -> (Option<Value>, Vec<String>) {
    let m: PluginHostToHub = serde_json::from_value(m).unwrap();
    let mut said = Vec::new();
    let line = line_of(m, |s| said.push(s));
    let line = line.map(|l| {
        assert!(l.len() <= MAX_LINE, "{} bytes", l.len());
        assert_eq!(l.find('\n'), Some(l.len() - 1));
        serde_json::from_str(&l).unwrap()
    });
    (line, said)
}

// 4rtofl/Gasho.Daemon#464, 1: every message that answers one of gasho-hub's.
#[test]
fn an_answer_too_large_goes_as_an_error_with_its_request_id() {
    let large = "x".repeat(MAX_LINE);
    let node = json!({"part": {"tag": "markdown", "val": large}});
    for m in [
        json!({"type": "plugin.response", "requestId": "r", "result": large}),
        json!({"type": "plugin.response", "requestId": "r", "error": large}),
        json!({"type": "plugin.view.tree", "requestId": "r", "revision": 1, "tree": {"nodes": [node]}}),
        json!({"type": "plugin.view.result", "requestId": "r", "screen": [{"type": "toast", "message": large}]}),
    ] {
        let kind = m["type"].clone();
        let (line, said) = sent(m);
        assert_eq!(
            line,
            Some(json!({"type": kind, "requestId": "r", "error": ANSWER_TOO_LARGE}))
        );
        assert_eq!(said.len(), 1);
        assert!(
            said[0].contains(kind.as_str().unwrap()) && said[0].len() < 200,
            "{said:?}"
        );
    }
}

#[test]
fn what_is_no_answer_and_too_large_is_dropped_and_the_log_says_its_type_and_size_only() {
    let large = "x".repeat(MAX_LINE);
    let (line, said) = sent(json!({
        "type": "plugin.shared.set", "requestId": "r", "plugin": "p", "key": "k", "value": large,
    }));
    assert_eq!(line, None);
    assert_eq!(said.len(), 1);
    assert!(
        said[0].contains("(plugin.shared.set)") && said[0].contains(" bytes") && said[0].len() < 200,
        "{said:?}"
    );
}

#[test]
fn a_line_as_long_as_gasho_hub_reads_goes_as_it_is() {
    let around = json!({"type": "plugin.response", "requestId": "r", "result": ""})
        .to_string()
        .len()
        + 1;
    let m = json!({"type": "plugin.response", "requestId": "r", "result": "x".repeat(MAX_LINE - around)});
    let (line, said) = sent(m.clone());
    assert!(line == Some(m) && said.is_empty());
}
