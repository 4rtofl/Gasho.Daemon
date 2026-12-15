// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The types of the Senju (4rtofl/Gasho.Epic#782, the Beta feature senju) keep the protocol readable both ways:
// - a message of the shape before them (without screenGrants, screen, …) reads with the new types, and is written again
//   as it was;
// - what gasho-daemon reads (HubToDaemon) gains no field, only new types, which a gasho-daemon that does not know them
//   reads as Unrecognized and ignores. The new fields are only in what gasho-daemon sends (SessionInfo,
//   PermissionRequestInfo), which the Gasho server and the screens read, and which never come back inside HubToDaemon.
use std::collections::BTreeSet;

use gasho_protocol::{
    DaemonToHub, DeviceKind, HubToDaemon, HubToSenju, Int, MouseButton, PairRequest, ScreenCommand, ScreenLevel,
    ScreenRefusalKind, SenjuPolicy, SenjuToHub,
};
use serde_json::{Value, json};

fn read<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} does not read: {e}"))
}

fn again<T: serde::Serialize>(m: &T) -> Value {
    serde_json::to_value(m).unwrap()
}

#[test]
fn messages_without_the_new_fields_read_and_are_written_as_they_were() {
    let sessions = json!({
        "type": "sessions",
        "sessions": [{
            "sessionId": "s1",
            "cwd": "/w",
            "status": "waiting",
            "rcMode": "none",
            "prLinks": [],
            "managed": true,
            "permissionRequests": [{
                "id": "p1",
                "toolName": "Bash",
                "input": "{\"command\":\"npm test\"}",
                "summary": "npm test",
                "at": 1765780000000_i64,
                "always": "Bash(npm test:*)"
            }]
        }]
    });
    let m: DaemonToHub = read(&sessions);
    let DaemonToHub::Sessions { sessions: list } = &m else {
        panic!("read as {m:?}")
    };
    assert_eq!(list[0].screen_grants, None);
    assert_eq!(list[0].permission_requests.as_ref().unwrap()[0].screen, None);
    assert_eq!(again(&m), sessions);

    let pair = json!({ "code": "ABCD-1234", "kind": "machine", "name": "devbox" });
    let p: PairRequest = read(&pair);
    assert_eq!(p.kind, DeviceKind::Machine);
    assert_eq!(again(&p), pair);

    // What a Gasho server of today sends a gasho-daemon reads as before.
    let answer = json!({
        "type": "permission.answer",
        "requestId": "r1",
        "sessionId": "s1",
        "permissionId": "p1",
        "decision": "always"
    });
    let h: HubToDaemon = read(&answer);
    assert!(matches!(h, HubToDaemon::PermissionAnswer { .. }));
}

#[test]
fn the_new_fields_are_read_and_written() {
    let sessions = json!({
        "type": "sessions",
        "sessions": [{
            "sessionId": "s1",
            "cwd": "/w",
            "status": "waiting",
            "rcMode": "none",
            "prLinks": [],
            "screenGrants": [{ "device": "d1", "deviceName": "mac", "level": "view" }],
            "permissionRequests": [{
                "id": "p2",
                "toolName": "screen.click",
                "input": "{}",
                "at": 1,
                "always": "このセッションのあいだ、画面を操作する",
                "screen": {
                    "device": "d1",
                    "deviceName": "mac",
                    "level": "operate",
                    "holder": { "machine": "m2", "sessionId": "s9", "name": "other" }
                }
            }]
        }]
    });
    let m: DaemonToHub = read(&sessions);
    let DaemonToHub::Sessions { sessions: list } = &m else {
        panic!("read as {m:?}")
    };
    assert_eq!(list[0].screen_grants.as_ref().unwrap()[0].level, ScreenLevel::View);
    let ask = list[0].permission_requests.as_ref().unwrap()[0]
        .screen
        .as_ref()
        .unwrap();
    assert_eq!(ask.level, ScreenLevel::Operate);
    assert_eq!(ask.holder.as_ref().unwrap().session_id, "s9");
    assert_eq!(again(&m), sessions);
    // An empty list of grants stays apart from none.
    let mut empty = sessions.clone();
    empty["sessions"][0]["screenGrants"] = json!([]);
    assert_eq!(
        again(&read::<DaemonToHub>(&empty))["sessions"][0]["screenGrants"],
        json!([])
    );

    let pair = json!({ "code": "ABCD-1234", "kind": "senju", "name": "mac" });
    assert_eq!(read::<PairRequest>(&pair).kind, DeviceKind::Senju);
}

#[test]
fn a_screen_call_goes_from_gasho_daemon_to_gasho_senju_and_back() {
    let request = json!({
        "type": "screen.request",
        "requestId": "r1",
        "sessionId": "s1",
        "device": "d1",
        "permissionId": "p2",
        "command": { "type": "click", "x": 640, "y": 360.4, "button": "right", "count": 2, "modifiers": "shift" }
    });
    let m: DaemonToHub = read(&request);
    let DaemonToHub::ScreenRequest {
        command, permission_id, ..
    } = &m
    else {
        panic!("read as {m:?}")
    };
    assert_eq!(permission_id.as_deref(), Some("p2"));
    assert!(matches!(
        command,
        ScreenCommand::Click {
            x: Int(640),
            y: Int(360),
            button: Some(MouseButton::Right),
            count: Some(Int(2)),
            screenshot: None,
            ..
        }
    ));

    let to_senju = json!({
        "type": "screen.request",
        "requestId": "h1",
        "session": { "machine": "m1", "sessionId": "s1", "name": "app" },
        "command": { "type": "type_text", "text": "日本語", "screenshot": false }
    });
    let h: HubToSenju = read(&to_senju);
    assert_eq!(again(&h), to_senju);

    let refused = json!({
        "type": "screen.result",
        "requestId": "h1",
        "result": { "refused": { "kind": "needsHuman", "reason": "UAC の問いが出ています" } }
    });
    let s: SenjuToHub = read(&refused);
    let SenjuToHub::ScreenResult { result, .. } = &s else {
        panic!("read as {s:?}")
    };
    assert_eq!(result.refused.as_ref().unwrap().kind, ScreenRefusalKind::NeedsHuman);

    let answered = json!({
        "type": "screen.result",
        "requestId": "r1",
        "result": {
            "image": { "mime": "image/png", "data": "iVBORw0KGgo=", "width": 1440, "height": 900, "screen": "0" },
            "text": "押しました"
        }
    });
    let d: HubToDaemon = read(&answered);
    assert_eq!(again(&d), answered);
}

#[test]
fn gasho_daemon_is_told_the_senjus_and_the_persons_grants() {
    let senju = json!({
        "type": "senju",
        "devices": [{
            "id": "d1",
            "name": "mac",
            "connected": true,
            "platform": "macos",
            "screens": [{ "id": "0", "primary": true, "width": 1440, "height": 900, "scale": 2.0 }],
            "commands": ["screenshot", "zoom", "click"],
            "policy": "view",
            "operator": { "machine": "m1", "sessionId": "s1" }
        }]
    });
    let m: HubToDaemon = read(&senju);
    let HubToDaemon::Senju { devices } = &m else {
        panic!("read as {m:?}")
    };
    assert_eq!(devices[0].policy, SenjuPolicy::View);
    assert_eq!(again(&m), senju);

    let grant =
        json!({ "type": "screen.grant", "requestId": "r", "sessionId": "s1", "device": "d1", "level": "operate" });
    assert!(matches!(
        read::<HubToDaemon>(&grant),
        HubToDaemon::ScreenGrant {
            level: ScreenLevel::Operate,
            ..
        }
    ));
    let revoke = json!({ "type": "screen.revoke", "requestId": "r", "sessionId": "s1", "device": "d1" });
    assert!(matches!(read::<HubToDaemon>(&revoke), HubToDaemon::ScreenRevoke { .. }));
}

#[test]
fn what_a_newer_peer_adds_is_unrecognized() {
    // A type not known, in each direction and inside a command.
    assert_eq!(
        read::<HubToSenju>(&json!({ "type": "screen.stream" })),
        HubToSenju::Unrecognized
    );
    assert_eq!(
        read::<SenjuToHub>(&json!({ "type": "screen.frame" })),
        SenjuToHub::Unrecognized
    );
    assert_eq!(
        read::<ScreenCommand>(&json!({ "type": "pinch", "x": 1 })),
        ScreenCommand::Unrecognized
    );
    // A value not known.
    assert_eq!(read::<SenjuPolicy>(&json!("schedule")), SenjuPolicy::Unrecognized);
    assert_eq!(
        read::<ScreenRefusalKind>(&json!("quota")),
        ScreenRefusalKind::Unrecognized
    );
    assert_eq!(read::<DeviceKind>(&json!("watch")), DeviceKind::Unrecognized);
    // Unrecognized is never written: the Gasho server does not pass a command it cannot read on.
    assert!(serde_json::to_string(&ScreenCommand::Unrecognized).is_err());
}

/// The definitions a definition of protocol.schema.json reaches through `$ref`, itself included.
fn reachable(schema: &Value, from: &str) -> BTreeSet<String> {
    fn walk(v: &Value, found: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(r) = m.get("$ref").and_then(Value::as_str) {
                    found.push(r.trim_start_matches("#/definitions/").to_string());
                }
                m.values().for_each(|x| walk(x, found));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, found)),
            _ => {}
        }
    }
    let defs = schema["definitions"].as_object().unwrap();
    let mut seen = BTreeSet::new();
    let mut todo = vec![from.to_string()];
    while let Some(name) = todo.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let mut found = Vec::new();
        walk(&defs[&name], &mut found);
        todo.extend(found);
    }
    seen
}

#[test]
fn what_gasho_daemon_reads_holds_none_of_the_types_that_gained_fields() {
    let schema: Value = serde_json::from_str(include_str!("../schema/protocol.schema.json")).unwrap();
    let read_by_daemon = reachable(&schema, "HubToDaemon");
    // gasho-daemon drops a message with a field it does not know: the fields added for the Senju are in types it never
    // reads, so a gasho-daemon before them reads every message it is sent as before.
    for gained in ["SessionInfo", "PermissionRequestInfo", "DeviceKind", "PairRequest"] {
        assert!(!read_by_daemon.contains(gained), "HubToDaemon reaches {gained}");
    }
    assert!(reachable(&schema, "DaemonToHub").contains("PermissionRequestInfo"));
}
