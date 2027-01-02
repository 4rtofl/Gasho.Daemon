// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_protocol::{
    PermissionDecision, ScreenCommand, ScreenLevel, ScreenRefusalKind, ScreenSession, SenjuInfo, SenjuPolicy,
};

use super::{Access, Answer, Decision, level_of};

const MACHINE: &str = "m1";

fn me(session: &str) -> ScreenSession {
    ScreenSession {
        machine: MACHINE.into(),
        session_id: session.into(),
        name: Some(format!("{session} の名前")),
    }
}

fn senju(id: &str, policy: SenjuPolicy) -> SenjuInfo {
    SenjuInfo {
        can_read_logs: None,
        commands: None,
        connected: true,
        host: None,
        id: id.into(),
        last_seen: None,
        name: format!("{id}-pc"),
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

fn with(devices: Vec<SenjuInfo>) -> Access {
    let mut a = Access::default();
    a.set_devices(devices, MACHINE);
    a
}

fn refused(d: Decision) -> ScreenRefusalKind {
    match d {
        Decision::Refused(r) => r.kind,
        other => panic!("not refused: {other:?}"),
    }
}

fn asked(d: Decision) -> (String, bool, tokio::sync::oneshot::Receiver<Answer>) {
    match d {
        Decision::Ask { id, new, answer } => (id, new, answer),
        other => panic!("not asked: {other:?}"),
    }
}

#[test]
fn screenshot_and_zoom_view_and_the_rest_operate() {
    let view = [
        r#"{"type":"screenshot"}"#,
        r#"{"type":"zoom","x":0,"y":0,"width":10,"height":10}"#,
    ];
    let operate = [
        r#"{"type":"click","x":1,"y":2}"#,
        r#"{"type":"type_text","text":"日本語"}"#,
        r#"{"type":"key","keys":"ctrl+s"}"#,
        r#"{"type":"scroll","x":1,"y":2,"dx":0,"dy":3}"#,
        r#"{"type":"move","x":1,"y":2}"#,
        r#"{"type":"drag","x":1,"y":2,"toX":3,"toY":4}"#,
    ];
    for c in view {
        let c: ScreenCommand = serde_json::from_str(c).unwrap();
        assert_eq!(level_of(&c), ScreenLevel::View, "{c:?}");
    }
    for c in operate {
        let c: ScreenCommand = serde_json::from_str(c).unwrap();
        assert_eq!(level_of(&c), ScreenLevel::Operate, "{c:?}");
    }
}

#[test]
fn decide_refuses_a_senju_that_is_stopped_waits_for_the_person_or_is_not_connected_before_anything_else() {
    // Even with the policy that asks nothing, and a grant.
    let mut stopped = senju("a", SenjuPolicy::Operate);
    stopped.stopped = Some(true);
    let mut human = senju("b", SenjuPolicy::Operate);
    human.needs_human = Some("UAC の確認に答えてください".into());
    let mut away = senju("c", SenjuPolicy::Operate);
    away.connected = false;
    let mut a = with(vec![stopped, human, away]);
    a.grant("s1", "b", ScreenLevel::Operate);
    a.grant("s1", "c", ScreenLevel::Operate);
    assert_eq!(
        refused(a.decide(&me("s1"), "a", ScreenLevel::View, 1)),
        ScreenRefusalKind::Stopped
    );
    assert_eq!(
        refused(a.decide(&me("s1"), "b", ScreenLevel::View, 1)),
        ScreenRefusalKind::NeedsHuman
    );
    assert_eq!(
        refused(a.decide(&me("s1"), "c", ScreenLevel::View, 1)),
        ScreenRefusalKind::Offline
    );
    // One not registered.
    assert_eq!(
        refused(a.decide(&me("s1"), "z", ScreenLevel::View, 1)),
        ScreenRefusalKind::Offline
    );
}

#[test]
fn decide_refuses_with_the_policy_off_and_lets_through_what_the_policy_asks_nothing_for() {
    let mut a = with(vec![
        senju("off", SenjuPolicy::Off),
        senju("ask", SenjuPolicy::Ask),
        senju("view", SenjuPolicy::View),
        senju("operate", SenjuPolicy::Operate),
    ]);
    // "off": refused, not even asked (and a grant does not let it through).
    a.grant("s1", "off", ScreenLevel::Operate);
    assert_eq!(
        refused(a.decide(&me("s1"), "off", ScreenLevel::View, 1)),
        ScreenRefusalKind::Policy
    );
    // "view": viewing goes, operating is asked for.
    assert!(matches!(
        a.decide(&me("s1"), "view", ScreenLevel::View, 1),
        Decision::Go(None)
    ));
    asked(a.decide(&me("s1"), "view", ScreenLevel::Operate, 1));
    // "operate": both go.
    assert!(matches!(
        a.decide(&me("s1"), "operate", ScreenLevel::View, 1),
        Decision::Go(None)
    ));
    assert!(matches!(
        a.decide(&me("s1"), "operate", ScreenLevel::Operate, 1),
        Decision::Go(None)
    ));
    // "ask": both are asked for.
    asked(a.decide(&me("s1"), "ask", ScreenLevel::View, 1));
}

#[test]
fn a_grant_lets_its_level_through_and_operating_has_viewing_in_it() {
    let mut a = with(vec![senju("a", SenjuPolicy::Ask)]);
    a.grant("s1", "a", ScreenLevel::View);
    assert!(matches!(
        a.decide(&me("s1"), "a", ScreenLevel::View, 1),
        Decision::Go(None)
    ));
    asked(a.decide(&me("s1"), "a", ScreenLevel::Operate, 1));
    a.grant("s1", "a", ScreenLevel::Operate);
    assert!(matches!(
        a.decide(&me("s1"), "a", ScreenLevel::Operate, 1),
        Decision::Go(None)
    ));
    assert!(matches!(
        a.decide(&me("s1"), "a", ScreenLevel::View, 1),
        Decision::Go(None)
    ));
    // A grant does not fall by a lower one; another session has none.
    a.grant("s1", "a", ScreenLevel::View);
    assert_eq!(a.granted("s1", "a"), Some(ScreenLevel::Operate));
    asked(a.decide(&me("s2"), "a", ScreenLevel::View, 1));
    let g = a.grants_of("s1").unwrap();
    assert_eq!(
        (g[0].device.as_str(), g[0].device_name.as_str(), g[0].level),
        ("a", "a-pc", ScreenLevel::Operate)
    );
}

#[tokio::test]
async fn allow_lets_this_call_go_once_with_the_questions_id() {
    let mut a = with(vec![senju("a", SenjuPolicy::Ask)]);
    let (id, new, answer) = asked(a.decide(&me("s1"), "a", ScreenLevel::View, 5));
    assert!(new);
    // The question, as the session's permissionRequests show it.
    let q = a.questions_of("s1");
    assert_eq!(q.len(), 1);
    let s = q[0].screen.as_ref().unwrap();
    assert_eq!(
        (s.device.as_str(), s.device_name.as_str(), s.level),
        ("a", "a-pc", ScreenLevel::View)
    );
    assert!(s.holder.is_none());
    assert_eq!(q[0].always.as_deref(), Some("このセッションのあいだ、画面を見る"));
    assert!(id.starts_with(super::QUESTION_PREFIX));

    assert_eq!(a.answer("s1", &id, PermissionDecision::Allow, None), Ok(true));
    assert_eq!(answer.await.unwrap(), Answer::Once(id.clone()));
    // Once only: the next call is asked again.
    assert!(a.questions_of("s1").is_empty());
    assert_eq!(a.granted("s1", "a"), None);
    asked(a.decide(&me("s1"), "a", ScreenLevel::View, 6));
    // An answer to it again, or by another session, is refused.
    assert!(a.answer("s1", &id, PermissionDecision::Allow, None).is_err());
}

#[tokio::test]
async fn always_grants_the_level_for_the_session_and_deny_refuses_without_asking_again() {
    let mut a = with(vec![senju("a", SenjuPolicy::Ask)]);
    let (id, _, answer) = asked(a.decide(&me("s1"), "a", ScreenLevel::Operate, 1));
    // The same question while it is open: waited on, not asked twice.
    let (same, new, answer2) = asked(a.decide(&me("s1"), "a", ScreenLevel::Operate, 2));
    assert_eq!((same.as_str(), new), (id.as_str(), false));
    assert_eq!(a.questions_of("s1").len(), 1);
    assert!(a.answer("s2", &id, PermissionDecision::Always, None).is_err());
    assert_eq!(a.answer("s1", &id, PermissionDecision::Always, None), Ok(true));
    assert_eq!(answer.await.unwrap(), Answer::Always);
    assert_eq!(answer2.await.unwrap(), Answer::Always);
    assert!(matches!(
        a.decide(&me("s1"), "a", ScreenLevel::Operate, 3),
        Decision::Go(None)
    ));

    let (id, _, answer) = asked(a.decide(&me("s2"), "a", ScreenLevel::View, 1));
    assert_eq!(
        a.answer("s2", &id, PermissionDecision::Deny, Some("いまは触らないで".into())),
        Ok(true)
    );
    assert_eq!(answer.await.unwrap(), Answer::Denied(Some("いまは触らないで".into())));
    // Not asked again in this session: viewing, nor operating (which views).
    assert_eq!(
        refused(a.decide(&me("s2"), "a", ScreenLevel::View, 2)),
        ScreenRefusalKind::Denied
    );
    assert_eq!(
        refused(a.decide(&me("s2"), "a", ScreenLevel::Operate, 2)),
        ScreenRefusalKind::Denied
    );
    assert!(a.questions_of("s2").is_empty());
    // A grant from the session's card (screen.grant) lifts the refusal.
    a.grant("s2", "a", ScreenLevel::View);
    assert!(matches!(
        a.decide(&me("s2"), "a", ScreenLevel::View, 3),
        Decision::Go(None)
    ));
}

#[tokio::test]
async fn a_refusal_to_operate_still_lets_viewing_be_asked() {
    let mut a = with(vec![senju("a", SenjuPolicy::Ask)]);
    let (id, _, _answer) = asked(a.decide(&me("s1"), "a", ScreenLevel::Operate, 1));
    a.answer("s1", &id, PermissionDecision::Deny, None).unwrap();
    assert_eq!(
        refused(a.decide(&me("s1"), "a", ScreenLevel::Operate, 2)),
        ScreenRefusalKind::Denied
    );
    asked(a.decide(&me("s1"), "a", ScreenLevel::View, 2));
}

#[tokio::test]
async fn with_another_session_operating_allow_is_not_offered_and_always_moves_the_grant() {
    let mut held = senju("a", SenjuPolicy::Ask);
    held.operator = Some(me("s1"));
    let mut a = with(vec![held.clone()]);
    a.grant("s1", "a", ScreenLevel::Operate);
    // The holder itself goes as granted.
    assert!(matches!(
        a.decide(&me("s1"), "a", ScreenLevel::Operate, 1),
        Decision::Go(None)
    ));
    // Another session is asked whether to move it.
    let (id, _, answer) = asked(a.decide(&me("s2"), "a", ScreenLevel::Operate, 1));
    let q = &a.questions_of("s2")[0];
    let holder = q.screen.as_ref().unwrap().holder.as_ref().unwrap();
    assert_eq!(holder.session_id, "s1");
    assert_eq!(
        q.always.as_deref(),
        Some("このセッションのあいだ、画面を操作する（ほかのセッションから移す）")
    );
    // "allow" is not taken; the question stays.
    assert!(a.answer("s2", &id, PermissionDecision::Allow, None).is_err());
    assert_eq!(a.questions_of("s2").len(), 1);
    // Viewing is not held.
    assert!(
        a.questions_of("s2")
            .iter()
            .all(|q| q.screen.as_ref().unwrap().level == ScreenLevel::Operate)
    );
    a.answer("s2", &id, PermissionDecision::Always, None).unwrap();
    assert_eq!(answer.await.unwrap(), Answer::Always);
    assert_eq!(a.granted("s2", "a"), Some(ScreenLevel::Operate));
    // The Gasho server tells the new operator: the session that had it keeps viewing only.
    held.operator = Some(me("s2"));
    let changed = a.set_devices(vec![held], MACHINE);
    assert_eq!(changed.sessions, vec!["s1".to_string()]);
    assert_eq!(a.granted("s1", "a"), Some(ScreenLevel::View));
    assert_eq!(a.granted("s2", "a"), Some(ScreenLevel::Operate));
    // A session of another machine with the same id is another session.
    let mut other = senju("b", SenjuPolicy::Ask);
    other.operator = Some(ScreenSession {
        machine: "m2".into(),
        ..me("s2")
    });
    let mut a = with(vec![other]);
    asked(a.decide(&me("s2"), "b", ScreenLevel::Operate, 1));
    assert!(a.questions_of("s2")[0].screen.as_ref().unwrap().holder.is_some());
}

#[tokio::test]
async fn an_allow_that_comes_after_its_call_stopped_waiting_lets_the_next_call_go_once() {
    let mut a = with(vec![senju("a", SenjuPolicy::Ask)]);
    let (id, _, answer) = asked(a.decide(&me("s1"), "a", ScreenLevel::View, 1));
    drop(answer);
    assert_eq!(a.answer("s1", &id, PermissionDecision::Allow, None), Ok(false));
    match a.decide(&me("s1"), "a", ScreenLevel::View, 2) {
        Decision::Go(Some(p)) => assert_eq!(p, id),
        other => panic!("{other:?}"),
    }
    asked(a.decide(&me("s1"), "a", ScreenLevel::View, 3));
}

#[tokio::test]
async fn grants_go_when_the_session_ends_at_revoke_when_the_senju_stops_and_when_it_is_off_or_removed() {
    let devices = || vec![senju("a", SenjuPolicy::Ask), senju("b", SenjuPolicy::Ask)];
    let both = |a: &mut Access, s: &str| {
        a.grant(s, "a", ScreenLevel::Operate);
        a.grant(s, "b", ScreenLevel::View);
    };

    // 1. The session ends: its grants, refusals and questions go; its waiting calls are told.
    let mut a = with(devices());
    both(&mut a, "s1");
    let (_, _, answer) = asked(a.decide(&me("s9"), "a", ScreenLevel::View, 1));
    assert!(a.end_session("s1"));
    assert!(a.grants_of("s1").is_none());
    assert!(a.end_session("s9"));
    assert!(matches!(answer.await.unwrap(), Answer::Gone(_)));
    assert!(a.sessions().is_empty());

    // 2. screen.revoke: that Senju's only; the next call is asked again.
    let mut a = with(devices());
    both(&mut a, "s1");
    assert!(a.revoke("s1", "a"));
    assert_eq!(a.granted("s1", "a"), None);
    assert_eq!(a.granted("s1", "b"), Some(ScreenLevel::View));
    asked(a.decide(&me("s1"), "a", ScreenLevel::View, 1));
    assert!(!a.revoke("s1", "a"));

    // 3. The Senju stops: every grant of it goes, and its questions.
    let mut a = with(devices());
    both(&mut a, "s1");
    both(&mut a, "s2");
    let (_, _, answer) = asked(a.decide(&me("s3"), "a", ScreenLevel::View, 1));
    let mut stopped = devices();
    stopped[0].stopped = Some(true);
    let changed = a.set_devices(stopped, MACHINE);
    assert_eq!(changed.sessions, vec!["s1".to_string(), "s2".into(), "s3".into()]);
    assert_eq!(a.granted("s1", "a"), None);
    assert_eq!(a.granted("s2", "a"), None);
    assert_eq!(a.granted("s1", "b"), Some(ScreenLevel::View));
    assert!(matches!(answer.await.unwrap(), Answer::Gone(r) if r.kind == ScreenRefusalKind::Stopped));
    // Back again: asked again, not let through.
    a.set_devices(devices(), MACHINE);
    asked(a.decide(&me("s1"), "a", ScreenLevel::View, 2));

    // Its policy "off", or it is no longer registered: the same.
    let mut a = with(devices());
    both(&mut a, "s1");
    let mut off = devices();
    off[1].policy = SenjuPolicy::Off;
    a.set_devices(off, MACHINE);
    assert_eq!(a.granted("s1", "b"), None);
    a.set_devices(vec![senju("b", SenjuPolicy::Ask)], MACHINE);
    assert!(a.grants_of("s1").is_none());
    // Only disconnected: kept (the Gasho server keeps its record too).
    let mut a = with(devices());
    both(&mut a, "s1");
    let mut away = devices();
    away[0].connected = false;
    assert!(a.set_devices(away, MACHINE).sessions.is_empty());
    assert_eq!(a.granted("s1", "a"), Some(ScreenLevel::Operate));

    // 4. Another session is given the Senju to operate: see with_another_session_operating_….
    // 5. gasho-daemon restarts: Access lives in memory only (nothing of it is saved).

    // notAllowed from the Gasho server (it connected again): the grant goes and the person is asked again.
    let mut a = with(devices());
    both(&mut a, "s1");
    a.forget_device("s1", "a");
    asked(a.decide(&me("s1"), "a", ScreenLevel::Operate, 1));
}

#[test]
fn pick_takes_the_only_senju_or_the_one_named() {
    let a = with(vec![]);
    assert!(a.pick(None).is_err());
    let a = with(vec![senju("a", SenjuPolicy::Ask)]);
    assert_eq!(a.pick(None).unwrap().id, "a");
    let a = with(vec![senju("a", SenjuPolicy::Ask), senju("b", SenjuPolicy::Ask)]);
    assert!(a.pick(None).unwrap_err().contains("screen_devices"));
    assert_eq!(a.pick(Some("b")).unwrap().id, "b");
    assert_eq!(a.pick(Some("b-pc")).unwrap().id, "b");
    assert!(a.pick(Some("c")).is_err());
}
