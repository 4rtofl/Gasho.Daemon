// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::json;

use super::*;

const MIN: i64 = 60_000;

fn limit(window: &str, kind: &str, resets_at: Option<i64>) -> OrchestrationLimit {
    let mut l = json!({ "agent": "claude", "account": "home", "window": { "name": window }, "kind": kind });
    if let Some(t) = resets_at {
        l["resetsAt"] = json!(t);
    }
    serde_json::from_value(l).unwrap()
}

// 4rtofl/Gasho.Daemon#512
#[test]
fn the_person_is_asked_once_for_each_limit_until_it_is_reset_and_once_more_when_it_is_reached() {
    let dir = tempfile::tempdir().unwrap();
    let h = Handoffs::new(dir.path());
    let ask = |window: &str, kind: &str, resets_at: Option<i64>, now: i64| {
        h.ask("s", Some((limit(window, kind, resets_at), Vec::new())), now);
        h.asked("s", now).map(|a| a.id)
    };
    let decline = |now: i64| {
        h.change(|k| {
            k.answer("s", now);
            true
        });
    };
    let first = ask("Opus", "near", Some(100 * MIN), 0).unwrap();
    // Asked again for the same: the same question, which is over once the limit is reset or nothing is near it.
    assert_eq!(ask("Opus", "near", Some(100 * MIN), MIN), Some(first.clone()));
    assert_eq!(h.asked("s", 100 * MIN), None);
    assert!(h.ask("s", None, 2 * MIN) && h.asked("s", 2 * MIN).is_none());
    assert_ne!(ask("Opus", "near", Some(100 * MIN), 3 * MIN), Some(first));

    decline(4 * MIN);
    assert_eq!(ask("Opus", "near", Some(100 * MIN), 5 * MIN), None);
    // Another limit, and the same one reached.
    assert!(ask("Sonnet", "near", Some(100 * MIN), 5 * MIN).is_some());
    assert!(ask("Opus", "reached", Some(100 * MIN), 6 * MIN).is_some());
    decline(7 * MIN);
    // Its files say so too, after a restart.
    let again = Handoffs::new(dir.path());
    for kind in ["reached", "near"] {
        assert_eq!(ask("Opus", kind, Some(100 * MIN), 8 * MIN), None);
        again.ask("s", Some((limit("Opus", kind, Some(100 * MIN)), Vec::new())), 8 * MIN);
        assert_eq!(again.asked("s", 8 * MIN), None);
    }
    // Its next period.
    assert!(ask("Opus", "near", Some(500 * MIN), 101 * MIN).is_some());

    // For an hour when nothing tells when it is reset.
    ask("Haiku", "reached", None, 200 * MIN).unwrap();
    decline(200 * MIN);
    assert_eq!(ask("Haiku", "reached", None, 259 * MIN), None);
    assert!(ask("Haiku", "reached", None, 260 * MIN).is_some());
}
