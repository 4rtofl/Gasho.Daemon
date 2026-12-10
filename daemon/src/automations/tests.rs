use gasho_protocol::{AutomationDay, AutomationFolder, AutomationTrigger};
use serde_json::json;

use super::*;

fn trigger(v: serde_json::Value) -> AutomationTrigger {
    serde_json::from_value(v).unwrap()
}

fn review_event() -> Event {
    Event {
        key: "review:R1".into(),
        kind: Kind::Review,
        at: 1,
        repo: Some("O/R".into()),
        number: Some(12),
        title: Some("直す".into()),
        url: Some("https://github.com/O/R/pull/12".into()),
        author: Some("Approver".into()),
        state: Some("changes_requested".into()),
        branch: Some("feat/1".into()),
        body: Some("判定: ❌ Reject".into()),
        pr: true,
        fork: false,
    }
}

#[test]
fn a_definition_is_checked_before_it_is_kept() {
    let review = trigger(json!({ "type": "review", "repo": "o/r" }));
    let worktree = AutomationFolder::Worktree;
    assert_eq!(
        check("triage", &review, &worktree, "/auto-review-triage {number}"),
        None
    );
    let wrong = [
        (" triage", review.clone(), worktree.clone(), "x"),
        (
            "t",
            trigger(json!({ "type": "review", "repo": "o" })),
            worktree.clone(),
            "x",
        ),
        // The worktree of a pull request is had only for an event of one.
        (
            "t",
            trigger(json!({ "type": "comment", "repo": "o/r" })),
            worktree.clone(),
            "x",
        ),
        (
            "t",
            trigger(json!({ "type": "schedule", "at": "9:00" })),
            AutomationFolder::Path("/w".into()),
            "x",
        ),
        (
            "t",
            trigger(json!({ "type": "schedule", "at": "09:00", "days": ["mon", "mon"] })),
            AutomationFolder::Path("/w".into()),
            "x",
        ),
        ("t", review.clone(), AutomationFolder::Path("w".into()), "x"),
        ("t", review.clone(), worktree.clone(), "{pr} を見る"),
        // No pull request's branch for a comment on an issue, nor anything for a time.
        (
            "t",
            trigger(json!({ "type": "comment", "repo": "o/r" })),
            AutomationFolder::Path("/w".into()),
            "{branch}",
        ),
        (
            "t",
            trigger(json!({ "type": "schedule", "at": "09:00" })),
            AutomationFolder::Path("/w".into()),
            "{number}",
        ),
        ("t", review.clone(), worktree.clone(), " "),
    ];
    for (name, t, f, prompt) in wrong {
        assert!(check(name, &t, &f, prompt).is_some(), "{name} {t:?} {f:?} {prompt}");
    }
    // Braces that are no placeholder are text.
    assert_eq!(check("t", &review, &worktree, "{\"a\": 1} {}"), None);
}

#[test]
fn an_event_matches_a_trigger_by_its_repository_author_verdict_and_text() {
    let e = review_event();
    for yes in [
        json!({ "type": "review", "repo": "o/r" }),
        json!({ "type": "review", "repo": "o/r", "author": "approver", "state": "changes_requested", "body": "❌ Reject" }),
    ] {
        assert!(matches(&trigger(yes.clone()), &e), "{yes}");
    }
    for no in [
        json!({ "type": "review", "repo": "o/x" }),
        json!({ "type": "review", "repo": "o/r", "author": "someone" }),
        json!({ "type": "review", "repo": "o/r", "state": "approved" }),
        json!({ "type": "review", "repo": "o/r", "body": "Accept" }),
        json!({ "type": "comment", "repo": "o/r" }),
        json!({ "type": "checks", "repo": "o/r" }),
    ] {
        assert!(!matches(&trigger(no.clone()), &e), "{no}");
    }
    let comment = Event {
        kind: Kind::Comment,
        pr: false,
        ..review_event()
    };
    assert!(matches(
        &trigger(json!({ "type": "comment", "repo": "o/r", "on": "issue" })),
        &comment
    ));
    assert!(!matches(
        &trigger(json!({ "type": "comment", "repo": "o/r", "on": "pr" })),
        &comment
    ));
    let checks = Event {
        kind: Kind::Checks,
        state: Some("failure".into()),
        ..review_event()
    };
    assert!(matches(
        &trigger(json!({ "type": "checks", "repo": "o/r", "conclusion": "failure" })),
        &checks
    ));
    assert!(!matches(
        &trigger(json!({ "type": "checks", "repo": "o/r", "conclusion": "success" })),
        &checks
    ));
}

#[test]
fn a_prompt_is_filled_in_with_the_events_values() {
    assert_eq!(
        fill(
            "/auto-review-triage {number} ({repo} {branch}) {url} by {author}: {title} {other}",
            &review_event()
        ),
        "/auto-review-triage 12 (O/R feat/1) https://github.com/O/R/pull/12 by Approver: 直す {other}"
    );
    // A value is put in as it is, once: no placeholder in it is filled, and no control character goes to the terminal.
    let e = Event {
        title: Some("{branch}\x1b[2J\r直す".into()),
        ..review_event()
    };
    assert_eq!(fill("{title} {{number}}", &e), "{branch}[2J直す {12}");
}

#[test]
fn githubs_answer_gives_the_submitted_reviews_the_comments_and_the_ended_checks() {
    let data = json!({
        "updated": { "nodes": [
            { "__typename": "PullRequest", "number": 12, "title": "直す", "url": "https://github.com/O/R/pull/12",
              "updatedAt": "2026-12-10T01:00:00Z", "headRefName": "feat/1", "isCrossRepository": false,
              "reviews": { "nodes": [
                { "id": "R1", "url": "u1", "state": "CHANGES_REQUESTED", "body": "b", "submittedAt": "2026-12-10T00:59:00Z", "author": { "login": "a" } },
                { "id": "R2", "state": "PENDING", "body": "", "submittedAt": null, "author": { "login": "a" } },
              ] },
              "comments": { "nodes": [{ "id": "C1", "url": "u2", "body": "c", "createdAt": "2026-12-10T00:58:00Z", "author": null }] } },
            { "__typename": "Issue", "number": 3, "title": "i", "url": "https://github.com/O/R/issues/3", "updatedAt": "2026-12-10T01:01:00Z",
              "comments": { "nodes": [{ "id": "C2", "url": "u3", "body": "d", "createdAt": "2026-12-10T00:57:00Z", "author": { "login": "b" } }] } },
        ] },
        "open": { "nodes": [
            { "number": 12, "title": "直す", "url": "https://github.com/O/R/pull/12", "headRefName": "feat/1", "isCrossRepository": true,
              "commits": { "nodes": [{ "commit": { "oid": "abc", "statusCheckRollup": { "state": "ERROR", "contexts": { "nodes": [
                { "__typename": "CheckRun", "completedAt": "2026-12-10T00:50:00Z" },
                { "__typename": "StatusContext", "createdAt": "2026-12-10T00:55:00Z" },
              ] } } } }] } },
            { "number": 14, "commits": { "nodes": [{ "commit": { "oid": "def", "statusCheckRollup": { "state": "PENDING", "contexts": { "nodes": [] } } } }] } },
        ] },
    });
    let read = github::read_of(&data, "O/R", 9);
    let keys: Vec<(&str, Kind, Option<&str>)> = read
        .events
        .iter()
        .map(|e| (e.key.as_str(), e.kind, e.state.as_deref()))
        .collect();
    assert_eq!(
        keys,
        [
            ("checks:o/r#12@abc:failure", Kind::Checks, Some("failure")),
            ("comment:C2", Kind::Comment, None),
            ("comment:C1", Kind::Comment, None),
            ("review:R1", Kind::Review, Some("changes_requested")),
        ]
    );
    let issue_comment = &read.events[1];
    assert_eq!(
        (issue_comment.pr, issue_comment.branch.as_deref(), issue_comment.number),
        (false, None, Some(3))
    );
    assert!(read.events[0].fork);
    assert_eq!(read.events[3].branch.as_deref(), Some("feat/1"));
    // Less than a page: the next read begins where this one began.
    assert_eq!(read.until, 9);

    let page: Vec<_> = (0..50)
        .map(|i| json!({ "__typename": "Issue", "number": i, "updatedAt": "2026-12-10T01:00:00Z", "comments": { "nodes": [] } }))
        .collect();
    let read = github::read_of(&json!({ "updated": { "nodes": page } }), "O/R", 9);
    assert_eq!(
        read.until,
        crate::js::date_parse("2026-12-10T01:00:00Z").unwrap() + OVERLAP_MS
    );
}

#[test]
fn a_read_of_github_asks_for_what_its_automations_need() {
    let args = github::args("o/r", 1_796_697_175_123, true, false);
    assert!(args.contains(&"updated=repo:o/r updated:>=2026-12-08T02:32:55Z sort:updated-asc".to_string()));
    assert!(args.contains(&"withUpdated=true".to_string()) && args.contains(&"withOpen=false".to_string()));
}

/// The local time of `ms`: hours, minutes, and the day of the week (0 is Sunday).
#[allow(deprecated)]
fn local(ms: i64) -> (i32, i32, i32) {
    let secs = ms.div_euclid(1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    (tm.tm_hour, tm.tm_min, tm.tm_wday)
}

#[test]
fn a_schedule_gives_the_last_time_of_the_day_not_after_now() {
    assert_eq!(schedule::clock_of("09:05"), Some((9, 5)));
    for wrong in ["9:05", "24:00", "09:60", "09-05", ""] {
        assert_eq!(schedule::clock_of(wrong), None, "{wrong}");
    }
    let now = crate::util::now_ms();
    let t = schedule::latest("07:30", None, now).unwrap();
    assert!(t <= now && now - t < 25 * 3600 * 1000);
    assert_eq!((local(t).0, local(t).1), (7, 30));
    // Only on another day of the week than today's: before today.
    let other = [
        AutomationDay::Sun,
        AutomationDay::Mon,
        AutomationDay::Tue,
        AutomationDay::Wed,
        AutomationDay::Thu,
        AutomationDay::Fri,
        AutomationDay::Sat,
    ][((local(now).2 + 1) % 7) as usize];
    let t = schedule::latest("23:59", Some(&[other]), now).unwrap();
    assert!(now - t > 24 * 3600 * 1000 && now - t < 7 * 24 * 3600 * 1000);
    assert_eq!(local(t).2, (local(now).2 + 1) % 7);
    let m = schedule::midnight(now);
    assert!(m <= now && now - m < 25 * 3600 * 1000 && local(m).0 == 0 && local(m).1 == 0);
}

#[test]
fn the_events_done_with_are_kept_while_a_read_may_list_them_again() {
    let day = 24 * 3600 * 1000;
    let now = 100 * day;
    let mut e = Events::default();
    e.read.insert("o/r".into(), now - 30 * day);
    e.done.insert("a old".into(), now - 31 * day);
    e.done.insert("a kept".into(), now - 30 * day - OVERLAP_MS);
    e.prune(now);
    assert_eq!(e.done.keys().collect::<Vec<_>>(), ["a kept"]);
    // Read just now: a week and a day back are kept, for a schedule.
    e.read.insert("o/r".into(), now);
    e.done.insert("a schedule".into(), now - 7 * day);
    e.prune(now);
    assert_eq!(e.done.keys().collect::<Vec<_>>(), ["a schedule"]);
}

#[test]
fn the_store_keeps_the_latest_runs_and_leaves_out_an_automation_it_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let good = json!({ "id": "a1", "name": "t", "trigger": { "type": "review", "repo": "o/r" }, "folder": { "type": "worktree" },
        "prompt": "p", "enabled": true, "createdAt": 1, "activeSince": 1 });
    let unknown = json!({ "id": "a2", "name": "u", "trigger": { "type": "release", "repo": "o/r" }, "folder": { "type": "worktree" },
        "prompt": "p", "enabled": true, "createdAt": 1, "activeSince": 1 });
    std::fs::write(
        dir.path().join("automations.json"),
        json!({ "automations": [good, unknown] }).to_string(),
    )
    .unwrap();
    let mut s = Store::load(dir.path());
    assert_eq!(s.automations.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["a1"]);
    for i in 0..RUNS_KEPT + 2 {
        s.add_run(gasho_protocol::AutomationRun {
            id: format!("r{i}"),
            automation_id: if i % 2 == 0 { "a1".into() } else { "a9".into() },
            name: "t".into(),
            at: gasho_protocol::Int(i as i64),
            event: review_event().protocol(),
            cwd: None,
            session_id: (i % 2 == 0).then(|| format!("s{i}")),
            skipped: None,
            error: None,
        });
    }
    s.save_runs();
    let s = Store::load(dir.path());
    assert_eq!(s.runs.len(), RUNS_KEPT);
    assert_eq!(
        s.runs_of(Some("a1"), 2)
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["r500", "r498"]
    );
    assert_eq!(s.started_since(RUNS_KEPT as i64), 1);
}
