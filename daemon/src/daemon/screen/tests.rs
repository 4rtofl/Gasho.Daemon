// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    HubToDaemon, Int, PermissionDecision, ScreenImage, ScreenLevel, ScreenRefusal, ScreenRefusalKind, ScreenResult,
    ScreenSession, SenjuInfo, SenjuPolicy,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::Daemon;
use super::super::trial::tests::{last_of, make};
use crate::managed::ManagedSession;

const SID: &str = "s-1";

fn senju(policy: SenjuPolicy) -> SenjuInfo {
    SenjuInfo {
        can_read_logs: None,
        commands: None,
        connected: true,
        host: None,
        id: "dev-1".into(),
        last_seen: None,
        name: "pc".into(),
        needs_human: None,
        operator: None,
        platform: None,
        policy,
        screens: Vec::new(),
        stopped: None,
        update: None,
        version: None,
    }
}

/// A daemon with a Senju, and the session SID of Claude Code with the key "k".
fn ready(dir: &std::path::Path, policy: SenjuPolicy) -> (Arc<Daemon>, UnboundedReceiver<String>) {
    let (d, sent) = make(dir);
    d.on_hub_message(HubToDaemon::Senju {
        devices: vec![senju(policy)],
    });
    d.managed().add(ManagedSession::new(SID, "t-1", 1, "/work", "作業"));
    d.bind_screen_key("k", SID);
    (d, sent)
}

async fn next_of(sent: &mut UnboundedReceiver<String>, kind: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let v: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if v["type"] == kind {
                return v;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {kind}"))
}

fn call(d: &Arc<Daemon>, tool: &str, args: Value) -> tokio::task::JoinHandle<Value> {
    let d = d.clone();
    let req = json!({ "op": "screen.call", "key": "k", "tool": tool, "arguments": args });
    tokio::spawn(async move { d.on_control(req).await })
}

fn shot() -> ScreenResult {
    ScreenResult {
        image: Some(ScreenImage {
            data: "iVBOR".into(),
            height: Int(900),
            mime: "image/png".into(),
            screen: None,
            width: Int(1440),
        }),
        ..Default::default()
    }
}

/// The question the session shows, once it is asked.
async fn question(d: &Arc<Daemon>) -> (String, ScreenLevel) {
    for _ in 0..100 {
        let q = d.screen.access.lock().unwrap().questions_of(SID);
        if let Some(q) = q.first() {
            return (q.id.clone(), q.screen.as_ref().unwrap().level);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("not asked");
}

fn answer(d: &Arc<Daemon>, id: &str, decision: PermissionDecision, message: Option<&str>) {
    d.on_hub_message(HubToDaemon::PermissionAnswer {
        request_id: format!("r-{id}"),
        session_id: SID.into(),
        permission_id: id.into(),
        decision,
        answers: None,
        mode: None,
        message: message.map(String::from),
    });
}

// 4rtofl/Gasho.Epic#2066
#[tokio::test]
async fn session_list_has_the_permission_to_use_a_screen_that_a_session_waits_for() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = ready(dir.path(), SenjuPolicy::Ask);
    let asks = || d.control_sessions()[0].get("asks").cloned();
    assert_eq!(asks(), None);
    let done = call(&d, "screen_screenshot", json!({}));
    let (id, _) = question(&d).await;
    let asked = asks().unwrap();
    assert_eq!(asked[0]["kind"], "permission", "{asked}");
    assert!(
        asked[0]["summary"].as_str().unwrap().starts_with("pcの画面を"),
        "{asked}"
    );
    answer(&d, &id, PermissionDecision::Deny, None);
    done.await.unwrap();
    assert_eq!(asks(), None);
}

#[tokio::test]
async fn allow_sends_this_call_with_the_questions_id_and_the_answer_has_the_screenshot() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Ask);
    let done = call(&d, "screen_screenshot", json!({}));
    let (id, level) = question(&d).await;
    assert_eq!(level, ScreenLevel::View);
    answer(&d, &id, PermissionDecision::Allow, None);
    let result = next_of(&mut sent, "command.result").await;
    assert_eq!(result["result"]["ok"], json!(true));
    let req = next_of(&mut sent, "screen.request").await;
    assert_eq!(req["sessionId"], json!(SID));
    assert_eq!(req["device"], json!("dev-1"));
    assert_eq!(req["command"], json!({ "type": "screenshot" }));
    assert_eq!(req["permissionId"], json!(id));
    d.on_hub_message(HubToDaemon::ScreenResult {
        request_id: req["requestId"].as_str().unwrap().into(),
        result: shot(),
    });
    let r = done.await.unwrap();
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["result"]["isError"], json!(false));
    assert_eq!(r["result"]["content"][0]["type"], json!("image"));
    // Recorded as an operation, as Gasho shows them.
    let hook = next_of(&mut sent, "hook").await;
    assert_eq!(hook["event"]["event"], json!("Gasho:screen.screenshot"));
    assert_eq!(hook["event"]["sessionId"], json!(SID));
    assert!(hook["event"]["summary"].as_str().unwrap().contains("pc: 撮る → 済み"));
    // Once only: the next call is asked again.
    let again = call(&d, "screen_screenshot", json!({}));
    question(&d).await;
    again.abort();
}

#[tokio::test]
async fn always_lets_the_rest_of_the_session_go_and_deny_tells_the_agent_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Ask);
    let done = call(&d, "screen_click", json!({ "x": 10, "y": 20 }));
    let (id, level) = question(&d).await;
    assert_eq!(level, ScreenLevel::Operate);
    answer(&d, &id, PermissionDecision::Always, None);
    let req = next_of(&mut sent, "screen.request").await;
    assert!(req.get("permissionId").is_none());
    // The session's card shows the grant.
    let mut sessions = vec![crate::daemon::new_session_for_tests(SID, "/work")];
    d.with_screen(&mut sessions);
    let g = sessions[0].screen_grants.as_ref().unwrap();
    assert_eq!((g[0].device.as_str(), g[0].level), ("dev-1", ScreenLevel::Operate));
    d.on_hub_message(HubToDaemon::ScreenResult {
        request_id: req["requestId"].as_str().unwrap().into(),
        result: shot(),
    });
    assert_eq!(done.await.unwrap()["result"]["isError"], json!(false));
    // Viewing too, without a question.
    let done = call(&d, "screen_screenshot", json!({}));
    let req = next_of(&mut sent, "screen.request").await;
    d.on_hub_message(HubToDaemon::ScreenResult {
        request_id: req["requestId"].as_str().unwrap().into(),
        result: shot(),
    });
    assert_eq!(done.await.unwrap()["result"]["isError"], json!(false));

    // Revoked from the session's card: asked again; refused, the agent is told what the person wrote.
    d.on_hub_message(HubToDaemon::ScreenRevoke {
        request_id: "rv".into(),
        session_id: SID.into(),
        device: "dev-1".into(),
    });
    assert_eq!(next_of(&mut sent, "command.result").await["result"]["ok"], json!(true));
    let done = call(&d, "screen_screenshot", json!({}));
    let (id, _) = question(&d).await;
    answer(&d, &id, PermissionDecision::Deny, Some("今はだめ"));
    let r = done.await.unwrap();
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("今はだめ"));
    let r = call(&d, "screen_screenshot", json!({})).await.unwrap();
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(d.screen.access.lock().unwrap().questions_of(SID).is_empty());
    // A grant from the session's card lets it go again.
    d.on_hub_message(HubToDaemon::ScreenGrant {
        request_id: "g".into(),
        session_id: SID.into(),
        device: "dev-1".into(),
        level: ScreenLevel::View,
    });
    assert_eq!(
        d.screen.access.lock().unwrap().granted(SID, "dev-1"),
        Some(ScreenLevel::View)
    );
}

#[tokio::test]
async fn with_another_session_operating_the_question_moves_it_and_allow_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Ask);
    let mut held = senju(SenjuPolicy::Ask);
    held.operator = Some(ScreenSession {
        machine: "m".into(),
        session_id: "s-other".into(),
        name: Some("ほか".into()),
    });
    d.on_hub_message(HubToDaemon::Senju { devices: vec![held] });
    let done = call(&d, "screen_type_text", json!({ "text": "こんにちは" }));
    let (id, _) = question(&d).await;
    let q = &d.screen.access.lock().unwrap().questions_of(SID)[0];
    assert_eq!(
        q.screen.as_ref().unwrap().holder.as_ref().unwrap().session_id,
        "s-other"
    );
    answer(&d, &id, PermissionDecision::Allow, None);
    let r = next_of(&mut sent, "command.result").await;
    assert_eq!(r["result"]["ok"], json!(false));
    answer(&d, &id, PermissionDecision::Always, None);
    let req = next_of(&mut sent, "screen.request").await;
    assert_eq!(req["command"], json!({ "type": "type_text", "text": "こんにちは" }));
    done.abort();
}

#[tokio::test]
async fn not_allowed_from_the_gasho_server_drops_the_grant_and_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Ask);
    d.screen
        .access
        .lock()
        .unwrap()
        .grant(SID, "dev-1", ScreenLevel::Operate);
    let done = call(&d, "screen_key", json!({ "keys": "Return" }));
    let req = next_of(&mut sent, "screen.request").await;
    // The Gasho server connected again meanwhile: it has no record of the person's leave.
    d.on_hub_message(HubToDaemon::ScreenResult {
        request_id: req["requestId"].as_str().unwrap().into(),
        result: ScreenResult {
            refused: Some(ScreenRefusal {
                kind: ScreenRefusalKind::NotAllowed,
                reason: "no record".into(),
            }),
            ..Default::default()
        },
    });
    let (id, _) = question(&d).await;
    assert_eq!(d.screen.access.lock().unwrap().granted(SID, "dev-1"), None);
    answer(&d, &id, PermissionDecision::Always, None);
    let req = next_of(&mut sent, "screen.request").await;
    d.on_hub_message(HubToDaemon::ScreenResult {
        request_id: req["requestId"].as_str().unwrap().into(),
        result: ScreenResult::default(),
    });
    assert_eq!(done.await.unwrap()["result"]["isError"], json!(false));
}

#[tokio::test(start_paused = true)]
async fn a_call_that_waits_too_long_says_so_and_a_late_answer_is_kept_for_the_next_call() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Ask);
    let done = call(&d, "screen_screenshot", json!({}));
    let (id, _) = question(&d).await;
    tokio::time::advance(super::ANSWER_WAIT + Duration::from_secs(1)).await;
    let r = done.await.unwrap();
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("答えがありません")
    );
    assert!(d.screen.late.lock().unwrap().contains(&id));
    // The question stays for the person to answer; when they do, the next call goes on it once.
    assert_eq!(d.screen.access.lock().unwrap().questions_of(SID).len(), 1);
    answer(&d, &id, PermissionDecision::Allow, None);
    assert_eq!(next_of(&mut sent, "command.result").await["result"]["ok"], json!(true));
    assert!(!d.screen.late.lock().unwrap().contains(&id));
    let done = call(&d, "screen_screenshot", json!({}));
    let req = next_of(&mut sent, "screen.request").await;
    assert_eq!(req["permissionId"], json!(id));
    done.abort();
}

#[tokio::test]
async fn the_policy_and_the_senjus_state_decide_before_anything_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    // "operate": nothing asked.
    let (d, mut sent) = ready(dir.path(), SenjuPolicy::Operate);
    let done = call(&d, "screen_drag", json!({ "x": 1, "y": 2, "toX": 3, "toY": 4 }));
    next_of(&mut sent, "screen.request").await;
    assert!(d.screen.access.lock().unwrap().questions_of(SID).is_empty());
    done.abort();
    // Stopped: refused, and its grants are gone.
    d.screen.access.lock().unwrap().grant(SID, "dev-1", ScreenLevel::View);
    let mut stopped = senju(SenjuPolicy::Ask);
    stopped.stopped = Some(true);
    d.on_hub_message(HubToDaemon::Senju { devices: vec![stopped] });
    assert_eq!(d.screen.access.lock().unwrap().granted(SID, "dev-1"), None);
    let r = call(&d, "screen_screenshot", json!({})).await.unwrap();
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("止める"));
    // The list and wait need no leave.
    let r = call(&d, "screen_devices", json!({})).await.unwrap();
    assert_eq!(r["result"]["isError"], json!(false));
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("pc（device: dev-1）：止められている")
    );
    let r = call(&d, "screen_wait", json!({ "seconds": 0 })).await.unwrap();
    assert_eq!(r["result"]["isError"], json!(false));
}

#[tokio::test]
async fn a_key_gasho_daemon_did_not_make_names_no_session_and_an_ended_session_loses_its_grants() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = ready(dir.path(), SenjuPolicy::Ask);
    let r = d
        .on_control(json!({ "op": "screen.call", "key": "other", "tool": "screen_screenshot" }))
        .await;
    assert_eq!(r["result"]["isError"], json!(true));
    // The keys outlast a restart of gasho-daemon (an update): the sessions' servers keep theirs.
    let saved: Value = serde_json::from_slice(&std::fs::read(dir.path().join("screen-keys.json")).unwrap()).unwrap();
    assert_eq!(saved, json!({ "k": SID }));
    let again = super::ScreenTools::new(dir.path());
    assert_eq!(again.keys.lock().unwrap().get("k").map(String::as_str), Some(SID));
    // A grant is in memory only: none after a restart.
    assert!(again.access.lock().unwrap().grants_of(SID).is_none());

    // The session is no longer listed: its grants go.
    d.screen
        .access
        .lock()
        .unwrap()
        .grant(SID, "dev-1", ScreenLevel::Operate);
    d.with_screen(&mut []);
    assert!(d.screen.access.lock().unwrap().grants_of(SID).is_none());
}

// 4rtofl/Gasho.Daemon#343: with no Beta feature to enable, the Senjus the Gasho server tells of are taken, and the
// sessions started once there is one get the screen tools; the capabilities say it (canSenju), so that the Gasho server
// tells of them.
#[tokio::test]
async fn the_screen_tools_are_there_once_the_gasho_server_tells_of_a_senju() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = make(dir.path());
    d.emit_capabilities();
    let caps = last_of(&mut sent, "capabilities");
    assert_eq!(caps["canSenju"], json!(true), "{caps}");
    assert!(caps.get("betaFeatures").is_none(), "{caps}");
    // No Senju yet: no tools.
    assert!(!d.screen_ready());
    assert!(!d.mcp_tools().screen);
    d.on_hub_message(HubToDaemon::Senju {
        devices: vec![senju(SenjuPolicy::Ask)],
    });
    assert!(d.screen_ready());
    assert!(d.mcp_tools().screen);
    d.managed().add(ManagedSession::new(SID, "t-1", 1, "/work", "作業"));
    d.bind_screen_key("k", SID);
    let done = call(&d, "screen_screenshot", json!({}));
    question(&d).await;
    // What an older Gasho server sends of the Beta features takes nothing away.
    d.on_hub_message(serde_json::from_str(r#"{"type":"beta","enabled":[]}"#).unwrap());
    assert!(d.screen_ready());
    d.on_hub_message(HubToDaemon::ScreenGrant {
        request_id: "g".into(),
        session_id: SID.into(),
        device: "dev-1".into(),
        level: ScreenLevel::View,
    });
    assert_eq!(next_of(&mut sent, "command.result").await["result"]["ok"], json!(true));
    done.abort();
}

#[test]
fn the_control_socket_calls_the_screen_tools_only_and_cannot_make_a_grant_or_set_a_policy() {
    use crate::control::parse_request;
    let ok = parse_request(&json!({ "op": "screen.call", "key": "k", "tool": "screen_click", "arguments": { "x": 1, "y": 2 }, "level": "operate" })).unwrap();
    // Only its own fields go on.
    assert_eq!(
        ok,
        json!({ "op": "screen.call", "key": "k", "tool": "screen_click", "arguments": { "x": 1, "y": 2 } })
    );
    assert!(parse_request(&json!({ "op": "screen.call", "key": "k", "tool": "grant" })).is_err());
    assert!(parse_request(&json!({ "op": "screen.call", "tool": "screen_click" })).is_err());
    assert!(
        parse_request(&json!({ "op": "screen.call", "key": "k", "tool": "screen_click", "arguments": [1] })).is_err()
    );
    for op in [
        "screen.grant",
        "screen.revoke",
        "screen.allow",
        "senju.policy.set",
        "permission.answer",
        "screen.request",
    ] {
        assert!(
            parse_request(
                &json!({ "op": op, "sessionId": SID, "device": "dev-1", "level": "operate", "policy": "operate" })
            )
            .unwrap_err()
            .starts_with("unknown op"),
            "{op}"
        );
    }
}

#[tokio::test]
async fn a_call_through_the_control_socket_with_another_sessions_answer_does_not_answer_a_question() {
    // Answering is the Gasho server's (the person's): the control socket's screen.call never takes a decision.
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = ready(dir.path(), SenjuPolicy::Ask);
    let done = call(&d, "screen_screenshot", json!({ "decision": "always" }));
    let r = done.await.unwrap();
    // `decision` is not a field of the command: refused as such, and nothing was granted.
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(d.screen.access.lock().unwrap().grants_of(SID).is_none());
}
