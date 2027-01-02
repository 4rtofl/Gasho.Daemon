// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::json;

use super::*;

fn waiting(by: &str, id: &str) -> Waiting {
    let given = json!({
        "task": { "prompt": "調べる", "isolation": "read", "folder": "/w" }, "name": id, "cwd": "/w",
        "on": { "agent": "claude", "model": "opus" }, "tried": [], "rerouted": [], "before": [],
    });
    Waiting {
        by: by.into(),
        asked: serde_json::from_value(json!({ "id": id, "name": id, "folder": "/w", "warnings": ["⚠"], "at": 1 }))
            .unwrap(),
        stage: Stage::Asked,
        given: serde_json::from_value(given).unwrap(),
        effort: Some("high".into()),
    }
}

fn stages(t: &Trusts) -> Vec<(String, Stage)> {
    t.all().into_iter().map(|w| (w.asked.id, w.stage)).collect()
}

#[test]
fn an_answer_is_taken_once_and_what_had_not_started_as_gasho_daemon_ended_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trusts::new(dir.path());
    for id in ["a", "b", "c"] {
        t.ask(waiting("g", id));
    }
    assert_eq!(t.answer("a", true).unwrap().asked.id, "a");
    assert!(t.answer("b", false).is_some());
    for (id, trust) in [("a", true), ("a", false), ("b", true), ("none", true)] {
        assert!(t.answer(id, trust).is_none(), "{id}");
    }
    let refused = Stage::NotStarted(REFUSED.into());
    let stage = |id: &str, s: &Stage| (id.to_string(), s.clone());
    assert_eq!(
        stages(&t),
        [
            stage("a", &Stage::Starting),
            stage("b", &refused),
            stage("c", &Stage::Asked)
        ]
    );
    assert_eq!(
        stages(&Trusts::new(dir.path())),
        [
            stage("a", &Stage::Asked),
            stage("b", &refused),
            stage("c", &Stage::Asked)
        ]
    );
}

#[test]
fn what_claude_code_points_out_anew_is_asked_in_its_place_under_another_id() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trusts::new(dir.path());
    t.ask(waiting("g", "a"));
    t.ask(waiting("g", "b"));
    t.answer("a", true);
    t.not_started("a", &NotStarted::Untrusted(vec!["⚠ 2".into()]));
    let all = t.all();
    let first = &all[0].asked;
    assert!(first.id != "a" && all[0].stage == Stage::Asked);
    assert_eq!((&first.warnings[..], first.at), (&["⚠ 2".to_string()][..], Int(1)));
    assert_eq!(all[1].asked.id, "b");
    assert!(t.answer("a", true).is_none());
}

#[test]
fn what_waits_goes_with_the_work_that_is_handed_on_also_while_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trusts::new(dir.path());
    for (by, id) in [("g", "a"), ("g", "b"), ("other", "c")] {
        t.ask(waiting(by, id));
    }
    t.answer("a", true);
    t.hand_on("g", "next");
    let by: Vec<String> = t.all().into_iter().map(|w| w.by).collect();
    assert_eq!(by, ["next", "next", "other"]);
    assert_eq!(t.started("a").as_deref(), Some("next"));
    assert_eq!(t.started("a"), None);
}

#[test]
fn a_limit_that_what_waits_was_passed_over_for_goes_by_the_account_its_own_was_made_one_with() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trusts::new(dir.path());
    let limit = json!({ "agent": "claude", "account": "gone", "window": {}, "kind": "reached" });
    let mut w = waiting("g", "a");
    w.given.rerouted =
        serde_json::from_value(json!([{ "from": { "agent": "claude", "model": "fable" }, "limit": limit }])).unwrap();
    t.ask(w);
    t.rename_account("gone", "kept");
    let kept = Trusts::new(dir.path()).all().remove(0).given.rerouted.remove(0);
    assert_eq!(kept.limit.account.as_deref(), Some("kept"));
}
