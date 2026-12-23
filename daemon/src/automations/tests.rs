// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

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
        ..Event::default()
    }
}

fn request_event(reviewer: &str, author: &str) -> Event {
    Event {
        key: "review-request:RR1".into(),
        kind: Kind::ReviewRequest,
        at: 1,
        repo: Some("O/R".into()),
        number: Some(12),
        author: Some(author.into()),
        reviewer: Some(reviewer.into()),
        viewer: Some("Me".into()),
        branch: Some("epic/730".into()),
        pr: true,
        ..Event::default()
    }
}

#[test]
fn a_review_requested_matches_by_whom_it_is_requested_of_and_who_opened_the_pull_request() {
    let t = |v: serde_json::Value| {
        let mut o = json!({ "type": "reviewRequest", "repo": "o/r" });
        o.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
        trigger(o)
    };
    let e = request_event("me", "gasho-bot[bot]");
    assert!(matches(&t(json!({})), &e));
    // @me is the one gh is logged in as when it is read.
    assert!(matches(&t(json!({ "reviewer": "@me" })), &e));
    assert!(matches(&t(json!({ "reviewer": "ME", "author": "Gasho-Bot[bot]" })), &e));
    assert!(!matches(&t(json!({ "reviewer": "@me" })), &request_event("other", "x")));
    assert!(!matches(&t(json!({ "reviewer": "other" })), &e));
    assert!(!matches(&t(json!({ "author": "someone" })), &e));
    // Not known who gh is logged in as: not of @me.
    let unknown = Event {
        viewer: None,
        ..e.clone()
    };
    assert!(!matches(&t(json!({ "reviewer": "@me" })), &unknown));
    // Another repository, another kind of event.
    assert!(!matches(
        &trigger(json!({ "type": "reviewRequest", "repo": "o/x" })),
        &e
    ));
    assert!(!matches(&t(json!({})), &review_event()));
    assert!(!matches(&trigger(json!({ "type": "review", "repo": "o/r" })), &e));
    assert_eq!(e.protocol().kind, AutomationEventKind::ReviewRequest);
    assert_eq!(e.protocol().reviewer.as_deref(), Some("me"));

    // Checked: no team, no line breaks; a worktree and {branch} are of its pull request.
    let wt = AutomationFolder::Worktree;
    assert_eq!(
        check(
            "n",
            &t(json!({ "reviewer": "@me" })),
            &wt,
            "/epic-review {number} {branch}"
        ),
        None
    );
    assert!(
        check("n", &t(json!({ "reviewer": "o/team" })), &wt, "p")
            .unwrap()
            .contains("チーム")
    );
    assert!(check("n", &t(json!({ "author": "a\nb" })), &wt, "p").is_some());
    assert!(check("n", &t(json!({ "reviewer": "" })), &wt, "p").is_some());
}

#[test]
fn the_reviews_requested_of_people_are_read_each_time_they_are_requested() {
    let data = json!({
        "viewer": { "login": "me" },
        "updated": { "nodes": [
            { "__typename": "PullRequest", "number": 5, "title": "Epic", "url": "https://github.com/O/R/pull/5", "updatedAt": "2026-12-10T01:00:00Z",
              "headRefName": "epic/730", "isCrossRepository": false, "author": { "login": "bot" },
              "reviews": { "nodes": [] }, "comments": { "nodes": [] },
              "timelineItems": { "nodes": [
                { "id": "RR1", "createdAt": "2026-12-10T00:50:00Z", "requestedReviewer": { "__typename": "User", "login": "me" } },
                { "id": "RR2", "createdAt": "2026-12-10T00:51:00Z", "requestedReviewer": { "__typename": "Team" } },
                { "id": "RR3", "createdAt": "2026-12-10T00:59:00Z", "requestedReviewer": { "__typename": "User", "login": "me" } },
              ] } },
        ] },
    });
    let read = github::read_of(&data, "O/R", 9);
    let got: Vec<_> = read
        .events
        .iter()
        .map(|e| {
            (
                e.key.as_str(),
                e.kind,
                e.reviewer.as_deref(),
                e.author.as_deref(),
                e.viewer.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "review-request:RR1",
                Kind::ReviewRequest,
                Some("me"),
                Some("bot"),
                Some("me")
            ),
            (
                "review-request:RR3",
                Kind::ReviewRequest,
                Some("me"),
                Some("bot"),
                Some("me")
            ),
        ]
    );
    assert_eq!(
        (
            read.events[0].branch.as_deref(),
            read.events[0].number,
            read.events[0].pr
        ),
        (Some("epic/730"), Some(5), true)
    );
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
    assert_eq!(fill("PR {title} {{number}}", &e), "PR {branch}[2J直す {12}");
}

// 4rtofl/Gasho.Epic#1424: the same rule as the templates of Gasho.Plugins' github-review.
#[test]
fn a_value_that_starts_the_text_loses_its_leading_symbols_and_spaces() {
    let of = |branch: Option<&str>, title: &str| Event {
        branch: branch.map(String::from),
        title: Some(title.into()),
        ..review_event()
    };
    for title in ["!直す", "  ! 直す", "/直す", " \u{200b}\t!/ 直す", "\x1b!直す"] {
        let e = of(Some("!/feat"), title);
        assert_eq!(fill("{title} を見て", &e), "直す を見て", "{title:?}");
        assert_eq!(fill(" \n{title}", &e), " \n直す", "{title:?}");
        // The value before it came to nothing: none, or symbols only.
        assert_eq!(fill("{branch}{title}", &of(None, title)), "直す", "{title:?}");
        assert_eq!(fill("{branch} {title}", &of(Some("!/"), title)), "直す", "{title:?}");
    }
    assert_eq!(fill("{branch}: {title}", &of(Some("!/feat"), "!直す")), "feat: !直す");
    // The text's own words that a value which came to nothing leaves at the start lose them too.
    assert_eq!(fill("{branch}!{title}", &of(None, "/直す")), "直す");
    assert_eq!(fill("{branch} / {other} {number}", &of(None, "")), "other} 12");
    assert_eq!(fill("{title}", &of(None, "!!!")), "");
}

#[test]
fn a_text_that_starts_with_its_own_words_is_filled_in_as_it_is() {
    let e = Event {
        title: Some("!/ 直す".into()),
        branch: Some("!feat".into()),
        ..review_event()
    };
    for (prompt, filled) in [
        ("/auto-review-triage {number}", "/auto-review-triage 12"),
        ("/triage {branch} {title}", "/triage !feat !/ 直す"),
        ("次の PR を見て：{title}", "次の PR を見て：!/ 直す"),
        ("!{title}", "!!/ 直す"),
        ("- {title}", "- !/ 直す"),
        ("/毎朝のまとめ", "/毎朝のまとめ"),
    ] {
        assert_eq!(fill(prompt, &e), filled);
    }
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
    let wants = github::Wants {
        updates: true,
        ..Default::default()
    };
    let args = github::args("o/r", 1_796_697_175_123, wants);
    assert!(args.contains(&"updated=repo:o/r updated:>=2026-12-08T02:32:55Z sort:updated-asc".to_string()));
    assert!(args.contains(&"withUpdated=true".to_string()) && args.contains(&"withOpen=false".to_string()));
    assert!(args.contains(&"withRequests=false".to_string()));
    // The reviews requested are of the pull requests updated.
    let wants = github::Wants {
        requests: true,
        ..Default::default()
    };
    let args = github::args("o/r", 1_796_697_175_123, wants);
    assert!(args.contains(&"withUpdated=true".to_string()) && args.contains(&"withRequests=true".to_string()));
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
            summary: None,
            finished_at: None,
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

#[test]
fn a_draft_is_kept_without_a_definition_and_one_with_a_wrong_emoji_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let a = |id: &str, more: serde_json::Value| {
        let mut a = json!({ "id": id, "name": id, "enabled": false, "createdAt": 1, "activeSince": 1 });
        a.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        a
    };
    let defined = json!({ "trigger": { "type": "schedule", "at": "09:00" }, "folder": { "type": "path", "path": "/w" }, "prompt": "p" });
    let mut with_emoji = defined.clone();
    with_emoji["emoji"] = json!("👀");
    let mut bad_emoji = defined.clone();
    bad_emoji["emoji"] = json!("ab");
    let mut draft_defined = defined.clone();
    draft_defined["draft"] = json!(true);
    let mut not_draft = defined.clone();
    not_draft["draft"] = json!(false);
    std::fs::write(
        dir.path().join("automations.json"),
        json!({ "automations": [
            a("draft", json!({ "draft": true, "emoji": "🧪", "chatSessionId": "c1" })),
            a("draft-defined", draft_defined),
            a("undefined", json!({})),
            a("emoji", with_emoji),
            a("bad-emoji", bad_emoji),
            a("not-draft", not_draft),
        ] })
        .to_string(),
    )
    .unwrap();
    let s = Store::load(dir.path());
    assert_eq!(
        s.automations.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        ["draft", "emoji", "not-draft"]
    );
    let draft = &s.automations[0];
    assert_eq!(draft.draft, Some(true));
    assert_eq!(draft.emoji.as_deref(), Some("🧪"));
    assert_eq!(draft.chat_session_id.as_deref(), Some("c1"));
    assert!(definition(draft).is_none());
    assert!(definition(&s.automations[1]).is_some());
    // `false` is read as absent, and written so.
    assert_eq!(s.automations[2].draft, None);
    s.save_automations();
    let text = std::fs::read_to_string(dir.path().join("automations.json")).unwrap();
    assert!(!text.contains("\"draft\": false"), "{text}");
}

#[test]
fn an_emoji_is_one_emoji_of_any_kind() {
    for e in [
        "👀",
        "☀️",
        "☀",
        "🔧",
        "👍🏽",
        "👨‍👩‍👧‍👦",
        "🏳️‍🌈",
        "🇯🇵",
        "1️⃣",
        "#⃣",
        "🏴󠁧󠁢󠁥󠁮󠁧󠁿",
        "©️",
        "🧑🏻‍💻",
    ] {
        assert!(is_emoji(e), "{e}");
        assert_eq!(check_emoji(e), None, "{e}");
    }
    for e in [
        "",
        "a",
        "ab",
        "1",
        "👀👀",
        "👀 ",
        " 👀",
        "👀a",
        "🇯",
        "🇯🇵🇺",
        "👀\u{200D}",
        "\u{200D}👀",
        "🏴󠁧󠁢",
        "👀\n",
        "あ",
    ] {
        assert!(!is_emoji(e), "{e:?}");
        assert!(check_emoji(e).is_some(), "{e:?}");
    }
    // At most 32 UTF-16 code units.
    let long = ["👨"; 12].join("\u{200D}");
    assert!(long.encode_utf16().count() > 32);
    assert!(!is_emoji(&long));
}

#[test]
fn a_summary_is_cut_at_its_limit() {
    assert_eq!(summary_of("  \n "), None);
    assert_eq!(summary_of(" 直しました。\n").as_deref(), Some("直しました。"));
    let exact = "あ".repeat(MAX_SUMMARY);
    assert_eq!(summary_of(&exact).as_deref(), Some(exact.as_str()));
    let cut = summary_of(&"あ".repeat(MAX_SUMMARY + 1)).unwrap();
    assert_eq!(cut.chars().count(), MAX_SUMMARY);
    assert!(cut.ends_with("あ…"));
}

#[test]
fn a_run_is_finished_once_by_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::load(dir.path());
    let run = |id: &str, session: Option<&str>| gasho_protocol::AutomationRun {
        id: id.into(),
        automation_id: "a1".into(),
        name: "t".into(),
        at: gasho_protocol::Int(1),
        event: review_event().protocol(),
        cwd: None,
        session_id: session.map(String::from),
        skipped: None,
        error: None,
        summary: None,
        finished_at: None,
    };
    s.add_run(run("r1", Some("s1")));
    s.add_run(run("r2", Some("s2")));
    let done = s.finish_run("s1", Some("直しました。".into()), 5).unwrap();
    assert_eq!(done.id, "r1");
    assert_eq!(done.summary.as_deref(), Some("直しました。"));
    assert_eq!(done.finished_at, Some(gasho_protocol::Int(5)));
    // Its next turn is not the run's.
    assert!(s.finish_run("s1", Some("また".into()), 6).is_none());
    assert!(s.finish_run("s9", None, 6).is_none());
    assert_eq!(s.runs[0].summary.as_deref(), Some("直しました。"));
    assert_eq!(s.runs[1].finished_at, None);
}

// ---- the sessions that stopped (4rtofl/Gasho.Epic#1251) ----

fn stop_event(state: &str, cwd: &str, body: &str) -> Event {
    Event {
        key: format!("session:s1:{state}:1"),
        kind: Kind::Session,
        at: 1,
        title: Some("#241 直す".into()),
        state: Some(state.into()),
        body: Some(body.into()),
        session_id: Some("s1".into()),
        cwd: Some(cwd.into()),
        ..Event::default()
    }
}

#[test]
fn a_session_that_stopped_matches_by_its_folder_how_it_stopped_and_the_text() {
    let t = |more: serde_json::Value| {
        let mut o = json!({ "type": "session", "in": "/w/epic" });
        o.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        trigger(o)
    };
    let ended = stop_event("ended", "/w/epic/issue-1", "❓ 確認: どちら？");
    for yes in [
        json!({}),
        json!({ "state": "ended" }),
        json!({ "state": "ended", "body": "❓" }),
        json!({ "in": "/w/epic/issue-1" }),
        json!({ "in": "/" }),
    ] {
        assert!(matches(&t(yes.clone()), &ended), "{yes}");
    }
    for no in [
        json!({ "state": "question" }),
        json!({ "body": "✅" }),
        json!({ "in": "/w/epic/issue" }),
        json!({ "in": "/w/epic/issue-1/daemon" }),
    ] {
        assert!(!matches(&t(no.clone()), &ended), "{no}");
    }
    assert!(matches(
        &t(json!({ "state": "question", "body": "どちら" })),
        &stop_event("question", "/w/epic", "どちらにしますか？")
    ));
    // Neither GitHub's events are a session's, nor a session's one of theirs.
    assert!(!matches(&t(json!({})), &review_event()));
    assert!(!matches(&trigger(json!({ "type": "review", "repo": "o/r" })), &ended));

    // The folder as its symbolic links lead: a session may have been started through one.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("real/issue-1")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
    let through = stop_event("ended", &dir.path().join("link/issue-1").to_string_lossy(), "");
    assert!(matches(
        &trigger(json!({ "type": "session", "in": dir.path().join("real").to_string_lossy() })),
        &through
    ));
}

#[test]
fn an_automation_of_a_session_that_stopped_starts_in_its_folder_with_its_values_only() {
    let t = trigger(json!({ "type": "session", "in": "/w", "state": "ended", "body": "❓" }));
    let worktree = AutomationFolder::Worktree;
    let prompt = "{session}（{title}）が {cwd} で止まった";
    assert_eq!(check("answer", &t, &worktree, prompt), None);
    assert_eq!(
        fill(prompt, &stop_event("ended", "/w/1", "")),
        "s1（#241 直す）が /w/1 で止まった"
    );
    let review = trigger(json!({ "type": "review", "repo": "o/r" }));
    let at = trigger(json!({ "type": "schedule", "at": "09:00" }));
    let folder = AutomationFolder::Path("/w".into());
    for (t, f, prompt) in [
        // No pull request's values for a session, nor a session's for the rest.
        (&t, &worktree, "{number}"),
        (&t, &worktree, "{branch}"),
        (&t, &worktree, "{url}"),
        (&review, &worktree, "{session}"),
        (&review, &worktree, "{cwd}"),
        (&at, &folder, "{title}"),
        (&trigger(json!({ "type": "session", "in": "w" })), &worktree, "p"),
        (
            &trigger(json!({ "type": "session", "in": "/w", "body": "" })),
            &worktree,
            "p",
        ),
        (
            &trigger(json!({ "type": "session", "in": "/w", "state": "asleep" })),
            &worktree,
            "p",
        ),
    ] {
        assert!(check("answer", t, f, prompt).is_some(), "{t:?} {prompt}");
    }
}
