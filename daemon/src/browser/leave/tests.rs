// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

const A: &str = "https://a.example";
const B: &str = "https://b.example";

fn asked(may: May) -> String {
    match may {
        May::Asked(id) => id,
        other => panic!("{other:?}"),
    }
}

// 4rtofl/Gasho.Daemon#430, 4
#[test]
fn a_site_is_asked_about_once_and_localhost_never() {
    let mut l = Leave::default();
    for local in [
        "http://localhost:3000",
        "https://localhost",
        "http://127.0.0.1:8080",
        "http://[::1]",
    ] {
        assert_eq!(l.may(local, "t", &[]), May::Yes, "{local}");
    }
    assert_eq!(l.questions(), vec![]);
    let id = asked(l.may(A, "t", &[]));
    assert!(id.starts_with(QUESTION_PREFIX));
    assert_eq!(asked(l.may(A, "t", &[])), id);
    let other = asked(l.may(B, "t", &[]));
    assert_ne!(other, id);
    let q = &l.questions()[0];
    assert_eq!(q.browser.as_ref().unwrap().site, A);
    assert_eq!(
        q.summary.as_deref(),
        Some("https://a.example をブラウザーで開いて操作する")
    );
    assert_eq!(l.asking(), Some((id.clone(), A.into())));
    // Once: the tab keeps it (Tab::once); nothing else does.
    let a = l.answer(&id, PermissionDecision::Allow, None).unwrap();
    assert_eq!(
        (a.given, a.of, a.late),
        (Given::Once, vec![(id.clone(), "t".into())], false)
    );
    assert_eq!(l.may(A, "t", &[A.into()]), May::Yes);
    assert_ne!(l.may(A, "t", &[]), May::Yes);
    assert!(l.answer(&id, PermissionDecision::Allow, None).is_err());
}

#[test]
fn an_answer_for_the_session_answers_every_tab_and_a_denial_lasts_the_turn() {
    let mut l = Leave::default();
    let first = asked(l.may(A, "t", &[]));
    let second = asked(l.may(A, "u", &[]));
    l.late(&second);
    let a = l.answer(&first, PermissionDecision::Always, None).unwrap();
    assert_eq!((a.of.len(), a.late), (2, true));
    assert!(a.line().contains(A));
    assert_eq!(l.may(A, "x", &[]), May::Yes);
    assert_eq!(l.questions(), vec![]);

    let id = asked(l.may(B, "t", &[]));
    let words = Some(" やめて ".to_string());
    let a = l.answer(&id, PermissionDecision::Deny, words).unwrap();
    assert_eq!(a.given, Given::Denied(Some("やめて".into())));
    assert_eq!(l.may(B, "t", &[]), May::No(Some("やめて".into())));
    l.turn_over();
    assert!(matches!(l.may(B, "t", &[]), May::Asked(_)));
    // What was allowed for the session outlives the turn.
    assert_eq!(l.may(A, "t", &[]), May::Yes);
}

#[test]
fn a_question_goes_with_its_tab_and_one_whose_call_gave_up_stays() {
    let mut l = Leave::default();
    let a = asked(l.may(A, "t", &[]));
    let b = asked(l.may(B, "t", &[]));
    l.moved("t", &[A.into()]);
    assert!(l.has(&a) && !l.has(&b));
    l.late(&a);
    assert_eq!(l.asking(), None);
    l.give_up();
    assert!(l.has(&a));
    l.again(&a);
    assert!(l.asking().is_some());
    l.moved("t", &[]);
    assert_eq!(l.questions(), vec![]);
}
