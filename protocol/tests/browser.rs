// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The messages of IntegratedBrowser (4rtofl/Gasho.Epic#1554). In protocol.ts those of a view are unions of their own,
// which the four directions name; here each is a type of its direction like the others, so that one not known is
// Unrecognized and does not lose the message.
use gasho_protocol::{BrowserInput, BrowserStatus, DaemonToHub, HubToDaemon};
use serde_json::{Value, json};

fn both_ways<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> T {
    let m: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} does not read: {e}"));
    assert_eq!(serde_json::to_value(&m).unwrap(), *v);
    m
}

#[test]
fn the_messages_of_a_view_are_types_of_their_direction() {
    let key = json!({ "type": "browser.input", "view": "v", "tab": "t",
        "input": { "type": "key", "action": "down", "code": "KeyA", "key": "a", "modifiers": ["shift"], "text": "A" } });
    let HubToDaemon::BrowserInput { input, .. } = both_ways(&key) else {
        panic!("not browser.input")
    };
    assert!(matches!(input, BrowserInput::Key { .. }));
    let refused = json!({ "type": "browser.refused", "view": "v", "message": "browser.frame", "seq": 3, "error": "x" });
    assert!(matches!(both_ways(&refused), HubToDaemon::BrowserRefused { .. }));
    assert!(matches!(both_ways(&refused), DaemonToHub::BrowserRefused { .. }));
    let state = json!({ "type": "browser.state", "view": "v", "status": "missing", "tabs": [] });
    let DaemonToHub::BrowserState { status, .. } = both_ways(&state) else {
        panic!("not browser.state")
    };
    assert_eq!(status, BrowserStatus::Missing);
}

#[test]
fn what_a_newer_peer_adds_to_a_view_is_unrecognized() {
    let m: HubToDaemon = serde_json::from_value(json!({ "type": "browser.later", "view": "v" })).unwrap();
    assert_eq!(m, HubToDaemon::Unrecognized);
    let touch = json!({ "type": "browser.input", "view": "v", "tab": "t", "input": { "type": "touch", "x": 1 } });
    let m: HubToDaemon = serde_json::from_value(touch).unwrap();
    assert!(matches!(
        m,
        HubToDaemon::BrowserInput {
            input: BrowserInput::Unrecognized,
            ..
        }
    ));
}
