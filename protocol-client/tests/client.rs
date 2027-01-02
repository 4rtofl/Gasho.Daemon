// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The messages between a screen's app and gasho-hub are read and written without losing anything, and nothing a newer
// peer adds (a `type`, a field, a value) costs an app the whole message (4rtofl/Gasho.Epic#2037).
use std::collections::HashMap;

use gasho_client_protocol::{
    AutomationFolder, AutomationTrigger, ClientToHub, HubToClient, Int, MachineInfo, PluginPart2, PluginTree2,
    ServerInfo, SessionStatus,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// A snapshot as gasho-hub sends it to a screen that asks for the latest operations only, with every field it adds
/// itself: written by gasho-hub (4rtofl/Gasho.Hub at 7124688) in a test of its relay.
fn snapshot() -> Value {
    serde_json::from_str(include_str!("snapshot.json")).unwrap()
}

/// JSON whose numbers are what they are in JavaScript, which has one kind: 20, written by an f64 as 20.0, is the same.
fn as_javascript(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(a) => a.iter().map(as_javascript).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), as_javascript(v))).collect()),
        other => other.clone(),
    }
}

/// Reads the message and writes it again: the same JSON, whose reading is given back.
fn round_trip<T: DeserializeOwned + Serialize>(m: &Value) -> T {
    let read: T = serde_json::from_value(m.clone()).unwrap_or_else(|e| panic!("{e}: {m}"));
    let written = serde_json::to_value(&read).unwrap();
    assert_eq!(as_javascript(&written), as_javascript(m));
    read
}

fn hub_to_client(m: Value) -> HubToClient {
    serde_json::from_value(m).unwrap()
}

#[test]
fn a_snapshot_of_gasho_hub_is_read_and_written_as_it_came() {
    let HubToClient::Snapshot {
        beta,
        machines,
        sent_at,
        server: Some(server),
        ..
    } = round_trip(&snapshot())
    else {
        panic!("not a snapshot with a server");
    };
    assert_eq!(sent_at.map(|at| at.len()), Some(1));
    assert!(beta.is_some());
    let failed = server.db_write_failed.expect("dbWriteFailed");
    assert!(failed.error.contains("database or disk is full"));
    assert_eq!(server.home_notification_kinds.map(|kinds| kinds.len()), Some(2));
    assert_eq!(
        server.sidebar_items.expect("sidebarItems").hidden,
        ["plugin:kanban:board"]
    );
    let machine = &machines[0];
    assert_eq!(
        (
            machine.can_senju,
            machine.can_launch_browser,
            machine.can_set_account_cvp
        ),
        (Some(true), Some(true), Some(true))
    );
}

#[test]
fn the_messages_gasho_hub_sends_are_read_and_written_as_they_came() {
    let run = json!({"id": "r1", "automationId": "a1", "name": "見張り", "at": 1000, "summary": "済み", "finishedAt": 2000,
        "event": {"kind": "review", "at": 900, "repo": "4rtofl/app", "number": 17}, "sessionId": "s1"});
    let mut machine = snapshot()["machines"][0].clone();
    machine["canCheckWorktrees"] = json!(true);
    machine["canListFolders"] = json!(true);
    machine["canSetUpTools"] = json!(true);
    machine["canMonitor"] = json!(true);
    let host = json!({"mark": "0123456789abcdef0123456789abcdef", "os": "linux", "osName": "Ubuntu"});
    machine["host"] = host.clone();
    let mut server = snapshot()["server"].clone();
    server["host"] = host.clone();
    for m in [
        json!({"type": "server", "server": server}),
        json!({"type": "senju", "devices": [{"id": "s1", "name": "desk", "connected": true, "screens": [],
            "policy": "ask", "host": host}]}),
        json!({"type": "automationRun", "machine": "m", "run": run}),
        json!({"type": "beta", "beta": {"channel": "beta", "features": [], "concluded": []}}),
        json!({"type": "machine", "machine": machine}),
        json!({"type": "server", "server": snapshot()["server"]}),
        json!({"type": "machine.sessions", "machine": "m", "seq": 3, "ids": ["s1"],
            "sessions": snapshot()["machines"][0]["sessions"]}),
        json!({"type": "transcript.append", "machine": "m", "sessionId": "s1", "entries": []}),
        json!({"type": "command.result", "requestId": "r", "machine": "m", "result": {"ok": false, "error": "e"}}),
        json!({"type": "command.result", "requestId": "r", "machine": "m", "result": {"ok": true, "gone": ["/w/"]}}),
        json!({"type": "command.result", "requestId": "r", "machine": "m", "result": {"ok": true, "gone": []}}),
        json!({"type": "command.result", "requestId": "r", "machine": "m", "result": {"ok": true, "folders": {
            "path": "/w", "home": "/h", "truncated": true, "entries": [{"name": "a"},
            {"name": "b", "git": true, "branch": "main"}, {"name": "c", "denied": true}]}}}),
        json!({"type": "worktree.removed", "machine": "m"}),
        json!({"type": "setup.tool", "machine": "m", "tool": {"id": "claude", "installed": false, "canLogin": true,
            "install": {"state": "failed", "startedAt": 1000, "error": "e"}}}),
        json!({"type": "setup.tool", "machine": "m", "tool": {"id": "gh", "installed": true, "version": "2.108.0",
            "login": "loginRequired", "canLogin": true, "githubLogin": {"loginId": "l", "userCode": "ABCD-1234",
            "url": "https://github.com/login/device", "needsCode": false, "startedAt": 1000}}}),
        json!({"type": "command.result", "requestId": "r", "machine": "m", "result": {"ok": false, "error": "e",
            "setupTools": [{"id": "git", "installed": false, "manualCommand": "sudo dnf install -y git"}]}}),
        json!({"type": "machine.monitor", "machine": "m", "sample": {"at": 1000, "gpus": [{"id": "0000:03:00.0",
            "vendor": "intel", "clockMhz": 300, "clockMaxMhz": 1300, "unreadable": "permission"}]}}),
        json!({"type": "machine.monitor", "machine": "m"}),
        json!({"type": "terminal.output", "terminal": "t", "data": "x", "reset": true}),
        json!({"type": "plugin.response", "requestId": "r", "result": null}),
        json!({"type": "browser.closed", "view": "v", "error": "e"}),
        json!({"type": "pong"}),
    ] {
        let read: HubToClient = round_trip(&m);
        assert_ne!(read, HubToClient::Unrecognized, "{m}");
    }
}

#[test]
fn the_messages_a_screen_sends_are_read_and_written_as_they_came() {
    for m in [
        json!({"type": "transcript.watch", "sessions": [{"machine": "m", "sessionId": "s1"}]}),
        json!({"type": "transcript.watch", "sessions": []}),
        json!({"type": "monitor.watch", "machine": "m"}),
        json!({"type": "monitor.watch"}),
        json!({"type": "homeNotificationKinds.set", "requestId": "r", "kinds": ["done", "error"]}),
        json!({"type": "sidebarItems.set", "requestId": "r", "order": ["home"], "hidden": ["plugin:kanban:board"]}),
        json!({"type": "features", "features": ["machine.sessions"], "beta": ["senju"]}),
        json!({"type": "transcript.get", "machine": "m", "sessionId": "s1", "limit": 80}),
        json!({"type": "worktree.place", "requestId": "r", "machine": "m", "path": "/w", "heading": null}),
        json!({"type": "worktree.remove", "requestId": "r", "machine": "m", "path": "/w", "force": true}),
        json!({"type": "worktree.check", "requestId": "r", "machine": "m", "paths": ["/w/", "/v"]}),
        json!({"type": "folder.list", "requestId": "r", "machine": "m"}),
        json!({"type": "folder.list", "requestId": "r", "machine": "m", "path": "/w"}),
        json!({"type": "setup.get", "requestId": "r", "machine": "m"}),
        json!({"type": "setup.install", "requestId": "r", "machine": "m", "tool": "qwen", "termsAccepted": true}),
        json!({"type": "setup.git", "requestId": "r", "machine": "m", "name": "n", "email": "a@example.invalid"}),
        json!({"type": "setup.github.login", "requestId": "r", "machine": "m"}),
        json!({"type": "setup.github.login.cancel", "requestId": "r", "machine": "m", "loginId": "l"}),
        json!({"type": "session.input", "requestId": "r", "machine": "m", "sessionId": "s1", "text": "続けて"}),
        json!({"type": "ping"}),
    ] {
        let read: ClientToHub = round_trip(&m);
        assert_ne!(read, ClientToHub::Unrecognized, "{m}");
    }
}

#[test]
fn a_type_not_known_is_unrecognized_and_never_written() {
    let read = hub_to_client(json!({"type": "future.message", "x": {"y": [1]}}));
    assert_eq!(read, HubToClient::Unrecognized);
    assert!(serde_json::to_value(read).is_err());
    let read: ClientToHub = serde_json::from_value(json!({"type": "future.command", "requestId": "r"})).unwrap();
    assert_eq!(read, ClientToHub::Unrecognized);
    assert!(serde_json::to_value(read).is_err());
}

#[test]
fn fields_not_known_are_passed_by_and_the_rest_is_read() {
    let known = snapshot();
    let mut more = known.clone();
    for at in [
        "",
        "/catalog",
        "/catalog/plugins/0/wasm",
        "/events/0",
        "/latest",
        "/machines/0",
        "/machines/0/accounts/claude/accounts/0",
        "/machines/0/automations/0",
        "/machines/0/automations/0/folder",
        "/machines/0/automations/0/trigger",
        "/machines/0/sessions/0",
        "/machines/0/sessions/0/permissionRequests/0",
        "/machines/0/sessions/0/tokenHours/0/1",
        "/machines/0/sessions/0/worktree",
        "/machines/0/update/progress",
        "/plugins/0/hub",
        "/plugins/0/manifest",
        "/senju/0/screens/0",
        "/server",
        "/server/dbWriteFailed",
        "/server/orchestration/commander",
    ] {
        let object = more.pointer_mut(at).and_then(Value::as_object_mut);
        object.expect(at).insert("future".into(), json!({"x": [1, null]}));
    }
    assert_eq!(hub_to_client(more), hub_to_client(known));
}

#[test]
fn a_value_or_a_member_not_known_inside_a_message_is_unrecognized_alone() {
    let mut m = snapshot();
    m["machines"][0]["sessions"][0]["status"] = json!("asleep");
    m["machines"][0]["automations"][0]["folder"] = json!({"type": "future", "path": {"x": 1}});
    m["machines"][0]["automations"][0]["trigger"] = json!({"type": "future", "x": 1});
    let HubToClient::Snapshot { machines, .. } = hub_to_client(m) else {
        panic!("not a snapshot");
    };
    assert_eq!(machines[0].name, "ubuntu");
    assert_eq!(machines[0].sessions[0].status, SessionStatus::Unrecognized);
    let automation = &machines[0].automations.as_ref().unwrap()[0];
    assert_eq!(automation.folder, Some(AutomationFolder::Unrecognized));
    assert_eq!(automation.trigger, Some(AutomationTrigger::Unrecognized));
    let without = json!({"type": "future", "x": 1});
    assert_eq!(
        serde_json::from_value::<AutomationFolder>(without).unwrap(),
        AutomationFolder::Unrecognized
    );
}

#[test]
fn what_is_added_to_a_member_that_held_nothing_is_passed_by() {
    let with_folder = |folder: Value| {
        let mut m = snapshot();
        m["machines"][0]["automations"][0]["folder"] = folder;
        m
    };
    let known = with_folder(json!({"type": "worktree"}));
    let read = hub_to_client(with_folder(json!({"type": "worktree", "path": {"x": [1, null]}})));
    assert_eq!(read, hub_to_client(known.clone()));
    let written = serde_json::to_value(&read).unwrap();
    assert_eq!(as_javascript(&written), as_javascript(&known));
    // Whichever of the two comes first.
    for text in [
        r#"{"type": "worktree", "path": "/w"}"#,
        r#"{"path": "/w", "type": "worktree"}"#,
    ] {
        let read: AutomationFolder = serde_json::from_str(text).unwrap();
        assert_eq!(read, AutomationFolder::Worktree, "{text}");
    }
    let read: PluginPart2 = serde_json::from_value(json!({"tag": "divider", "val": {"x": 1}})).unwrap();
    assert_eq!(read, PluginPart2::Divider);
    assert_eq!(hub_to_client(json!({"type": "pong", "x": 1})), HubToClient::Pong);
}

#[test]
fn integers_are_read_rounded_and_written_whole() {
    let sent_at = |at: Value| {
        let mut m = snapshot();
        m["sentAt"] = json!([at]);
        match serde_json::from_value(m) {
            Ok(HubToClient::Snapshot { sent_at, .. }) => Ok(sent_at.unwrap()[0]),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.to_string()),
        }
    };
    assert_eq!(sent_at(json!(2.5)), Ok(Int(3)));
    assert_eq!(sent_at(json!(1004.9999999999999)), Ok(Int(1005)));
    assert!(sent_at(json!("80")).is_err());
    assert_eq!(serde_json::to_string(&Int(3)).unwrap(), "3");
}

#[test]
fn absent_and_empty_stay_apart() {
    let machine = |more: Value| {
        let mut m = json!({"id": "m", "name": "n", "connected": true, "lastSeen": 1, "sessions": []});
        m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        round_trip::<MachineInfo>(&m)
    };
    assert_eq!(machine(json!({})).repos, None);
    assert_eq!(machine(json!({"repos": []})).repos, Some(vec![]));
    assert_eq!(machine(json!({})).worktree_names, None);
    assert_eq!(
        machine(json!({"worktreeNames": {}})).worktree_names,
        Some(HashMap::new())
    );
    let server = |kinds: &str| -> ServerInfo {
        serde_json::from_str(&format!(r#"{{"version":"1","update":{{"canUpdate":false}}{kinds}}}"#)).unwrap()
    };
    assert_eq!(server("").home_notification_kinds, None);
    assert_eq!(
        server(r#","homeNotificationKinds":[]"#).home_notification_kinds,
        Some(vec![])
    );
}

/// The two revisions of the tree would read as one another once fields not known are passed by: it is kept as it came.
#[test]
fn a_views_tree_is_kept_as_it_came() {
    let two = json!({
        "nodes": [
            {"part": {"tag": "divider"}},
            {"part": {"tag": "code", "val": {"text": "x", "fromEnd": true, "tones": [[0, "merged"]]}}},
            {"part": {"tag": "rows", "val": [0, 1]}, "key": "root"},
        ],
        "header": {"title": "t", "actions": [0]},
        "fill": true,
    });
    for (revision, tree) in [
        (1, json!({"nodes": []})),
        (2, two.clone()),
        (2, json!({"nodes": [], "fill": false})),
    ] {
        let m = json!({"type": "plugin.view.tree", "requestId": "r", "revision": revision, "tree": tree});
        let HubToClient::PluginViewTree { tree: Some(read), .. } = round_trip(&m) else {
            panic!("no tree: {m}");
        };
        assert_eq!(read, tree);
    }
    // An app reads it by the message's revision.
    let read: PluginTree2 = round_trip(&two);
    assert!(read.fill);
}

// gasho-hub no longer sends Web Push and the apps no longer register for it (4rtofl/Gasho.Daemon#685): what an older
// one of either still sends is read as not known, and nothing of it is left in the protocol.
#[test]
fn what_an_older_peer_says_of_web_push_is_not_known() {
    let info = json!({"publicKey": "BPk",
        "subscriptions": [{"endpoint": "https://push.example/1", "kinds": ["done"]}]});
    let read = hub_to_client(json!({"type": "push", "push": info}));
    assert_eq!(read, HubToClient::Unrecognized);
    assert!(serde_json::to_value(read).is_err());

    let mut older = snapshot();
    older["push"] = info;
    let read: HubToClient = serde_json::from_value(older).unwrap();
    assert!(matches!(read, HubToClient::Snapshot { .. }));
    assert_eq!(
        as_javascript(&serde_json::to_value(read).unwrap()),
        as_javascript(&snapshot())
    );

    for m in [
        json!({"type": "push.subscribe", "kinds": ["done"],
            "subscription": {"endpoint": "https://push.example/1", "keys": {"p256dh": "p", "auth": "a"}}}),
        json!({"type": "push.unsubscribe", "endpoint": "https://push.example/1"}),
        json!({"type": "presence", "visible": true}),
    ] {
        let read: ClientToHub = serde_json::from_value(m.clone()).unwrap();
        assert_eq!(read, ClientToHub::Unrecognized, "{m}");
    }
    let ping: ClientToHub = round_trip(&json!({"type": "ping"}));
    assert_ne!(ping, ClientToHub::Unrecognized);
}

#[test]
fn the_protocol_has_nothing_of_web_push() {
    let source = include_str!("../../protocol/schema/protocol.ts");
    for gone in [
        "PushInfo",
        "PushSubscriptionInfo",
        "PushPayload",
        "Web Push",
        "\"push\"",
        "\"push.subscribe\"",
        "\"push.unsubscribe\"",
        "\"presence\"",
        "push?:",
    ] {
        assert!(!source.contains(gone), "protocol.ts: {gone}");
    }
    for (name, schema) in [
        (
            "protocol.schema.json",
            include_str!("../../protocol/schema/protocol.schema.json"),
        ),
        (
            "client.schema.json",
            include_str!("../../protocol/schema/client.schema.json"),
        ),
    ] {
        for gone in [
            "PushInfo",
            "PushSubscriptionInfo",
            "PushPayload",
            "Web Push",
            "\"push\"",
            "\"push.subscribe\"",
            "\"push.unsubscribe\"",
            "\"presence\"",
        ] {
            assert!(!schema.contains(gone), "{name}: {gone}");
        }
    }
}
