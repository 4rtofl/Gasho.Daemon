// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Updating gasho-senju from Gasho (4rtofl/Gasho.Epic#1979): the app asks the Gasho server (senju.update), which tells
// the gasho-senju (update); gasho-senju answers (update.result) and tells how far it is in its status (`update`), which
// the Gasho server passes on to the apps (SenjuInfo.update), beside the latest version (LatestVersions.senju).
// The messages of the apps (ClientToHub, HubToClient) are not made into Rust types here (schema/roots.ts): what is
// theirs alone is checked in protocol.ts itself.
use gasho_protocol::{HubToDaemon, HubToSenju, Int, SenjuInfo, SenjuToHub, SenjuUpdateInfo, SenjuUpdateStep};
use serde_json::{Value, json};

fn read<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} does not read: {e}"))
}

fn again<T: serde::Serialize>(m: &T) -> Value {
    serde_json::to_value(m).unwrap()
}

/// A Senju as the Gasho server told it before the update was added.
fn senju_before() -> Value {
    json!({
        "id": "d1",
        "name": "mac",
        "connected": true,
        "version": "0.3.0",
        "platform": "macos",
        "screens": [{ "id": "0", "primary": true, "width": 1440, "height": 900 }],
        "policy": "ask"
    })
}

/// Every field of SenjuUpdateInfo.
fn update_info() -> Value {
    json!({
        "canUpdate": true,
        "progress": { "version": "0.4.0", "step": "install", "at": 1767000000000_i64 },
        "failed": { "version": "0.3.9", "error": "SHA-256 が合いません", "at": 1766000000000_i64 },
        "rolledBack": { "from": "0.3.8", "to": "0.3.0", "error": "起動しませんでした", "at": 1765000000000_i64 }
    })
}

#[test]
fn the_gasho_server_tells_gasho_senju_to_update() {
    let update = json!({ "type": "update", "requestId": "r1", "version": "0.4.0" });
    let m: HubToSenju = read(&update);
    let HubToSenju::Update { request_id, version } = &m else {
        panic!("read as {m:?}")
    };
    assert_eq!(request_id, "r1");
    assert_eq!(version, "0.4.0");
    assert_eq!(again(&m), update);
}

#[test]
fn gasho_senju_answers_an_update_and_tells_how_far_it_is() {
    let done = json!({ "type": "update.result", "requestId": "r1", "ok": true });
    let m: SenjuToHub = read(&done);
    assert!(matches!(
        &m,
        SenjuToHub::UpdateResult {
            ok: true,
            error: None,
            ..
        }
    ));
    assert_eq!(again(&m), done);

    let refused =
        json!({ "type": "update.result", "requestId": "r1", "ok": false, "error": "今より古いバージョンです" });
    let m: SenjuToHub = read(&refused);
    let SenjuToHub::UpdateResult { ok, error, .. } = &m else {
        panic!("read as {m:?}")
    };
    assert!(!ok);
    assert_eq!(error.as_deref(), Some("今より古いバージョンです"));
    assert_eq!(again(&m), refused);

    let status = json!({ "type": "status", "stopped": false, "screens": [], "update": update_info() });
    let m: SenjuToHub = read(&status);
    let SenjuToHub::Status { update, .. } = &m else {
        panic!("read as {m:?}")
    };
    let update = update.as_ref().unwrap();
    assert!(update.can_update);
    assert_eq!(update.reason, None);
    let progress = update.progress.as_ref().unwrap();
    assert_eq!(progress.version, "0.4.0");
    assert_eq!(progress.step, SenjuUpdateStep::Install);
    assert_eq!(progress.at, Int(1767000000000));
    assert_eq!(update.failed.as_ref().unwrap().error, "SHA-256 が合いません");
    let back = update.rolled_back.as_ref().unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.3.8", "0.3.0"));
    assert_eq!(back.error.as_deref(), Some("起動しませんでした"));
    assert_eq!(again(&m), status);

    // A gasho-senju that cannot be updated from Gasho says why; the step of restarting; a step of a newer gasho-senju.
    let cannot: SenjuUpdateInfo =
        read(&json!({ "canUpdate": false, "reason": "install.sh で入れたものではありません" }));
    assert!(!cannot.can_update);
    assert_eq!(cannot.reason.as_deref(), Some("install.sh で入れたものではありません"));
    assert_eq!(read::<SenjuUpdateStep>(&json!("restart")), SenjuUpdateStep::Restart);
    assert_eq!(read::<SenjuUpdateStep>(&json!("trial")), SenjuUpdateStep::Unrecognized);
}

#[test]
fn a_status_and_a_senju_without_update_read_as_before() {
    let status = json!({
        "type": "status",
        "stopped": false,
        "needsHuman": "ロック画面が出ています",
        "screens": [{ "id": "0", "width": 1440, "height": 900 }],
        "commands": ["screenshot", "zoom"]
    });
    let m: SenjuToHub = read(&status);
    assert!(matches!(&m, SenjuToHub::Status { update: None, .. }));
    assert_eq!(again(&m), status);

    let info: SenjuInfo = read(&senju_before());
    assert_eq!(info.update, None);
    assert_eq!(again(&info), senju_before());

    // What the Gasho server sends gasho-daemon: without `update`, as before.
    let to_daemon = json!({ "type": "senju", "devices": [senju_before()] });
    let m: HubToDaemon = read(&to_daemon);
    assert_eq!(again(&m), to_daemon);
}

#[test]
fn a_senju_with_update_reads() {
    let mut with = senju_before();
    with["update"] = update_info();
    let info: SenjuInfo = read(&with);
    let update = info.update.as_ref().unwrap();
    assert!(update.can_update);
    assert_eq!(update.progress.as_ref().unwrap().step, SenjuUpdateStep::Install);
    assert_eq!(again(&info), with);
}

/// The body of an exported declaration of protocol.ts (up to the next one), on one line with single spaces.
fn declaration(name: &str) -> String {
    let source = include_str!("../schema/protocol.ts");
    let start = ["export type ", "export interface "]
        .iter()
        .find_map(|kind| source.find(&format!("{kind}{name} ")))
        .unwrap_or_else(|| panic!("protocol.ts has no {name}"));
    let body = &source[start..];
    let end = body[1..].find("\nexport ").map_or(body.len(), |i| i + 1);
    body[..end].split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_app_asks_the_gasho_server_to_update_a_senju() {
    assert!(
        declaration("ClientToHub")
            .contains(r#"| { type: "senju.update"; requestId: string; device: string; version: string }"#),
        "ClientToHub has no senju.update"
    );
}

#[test]
fn the_apps_are_told_the_latest_gasho_senju_and_a_senjus_update() {
    assert!(
        declaration("LatestVersions").contains(" senju?: string;"),
        "LatestVersions has no senju"
    );
    assert!(
        declaration("SenjuInfo").contains(" update?: SenjuUpdateInfo;"),
        "SenjuInfo has no update"
    );
    // The apps get SenjuInfo in snapshot's `senju` and in senju.
    let to_client = declaration("HubToClient");
    assert!(to_client.contains("latest?: LatestVersions;"));
    assert!(to_client.contains("senju?: SenjuInfo[];"));
    assert!(to_client.contains(r#"| { type: "senju"; devices: SenjuInfo[] }"#));
}
