// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon automation` against a made-up daemon that answers automation.list with `list` and the rest with ok.
use std::cell::RefCell;

use super::*;
use crate::control::boxed;

struct Daemon {
    list: Value,
    asked: RefCell<Vec<Value>>,
    out: RefCell<Vec<String>>,
}

fn daemon(list: Value) -> Daemon {
    Daemon {
        list,
        asked: RefCell::new(Vec::new()),
        out: RefCell::new(Vec::new()),
    }
}

fn io(d: &Daemon) -> AutomationCliIo<'_> {
    AutomationCliIo {
        request: Box::new(move |req| {
            d.asked.borrow_mut().push(req.clone());
            let mut answer = if req["op"] == "automation.list" {
                d.list.clone()
            } else {
                json!({ "ok": true, "automation": req.get("automation") })
            };
            // What the daemon says of whose events start it, for the tests that give it.
            if let Some(who) = d.list.get("runsFor") {
                answer["runsFor"] = who.clone();
            }
            boxed(async move { Ok(answer) })
        }),
        read_file: Box::new(|f| Ok(format!("file {f}"))),
        read_stdin: Box::new(|_| Ok("/auto-review-triage {number}\n".into())),
        out: Box::new(move |s| d.out.borrow_mut().push(s.to_string())),
        resolve: Box::new(|p| format!("/here/{p}")),
        here_repo: Box::new(|| boxed(async { Some("o/here".to_string()) })),
    }
}

fn args(s: &str) -> Vec<String> {
    s.split(' ').map(String::from).collect()
}

/// The request of `op` made.
fn asked(d: &Daemon, op: &str) -> Value {
    d.asked.borrow().iter().find(|r| r["op"] == op).cloned().unwrap()
}

fn triage() -> Value {
    json!({ "id": "a1", "name": "triage", "folder": { "type": "worktree" }, "prompt": "p",
        "trigger": { "type": "review", "repo": "o/r", "author": "approver", "body": "Reject" } })
}

#[tokio::test]
async fn add_makes_the_automation_of_the_options_with_the_current_folders_repository() {
    let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
    let a = args("add --name triage --on review --author approver --state changes_requested --worktree --prompt -");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "triage", "folder": { "type": "worktree" }, "prompt": "/auto-review-triage {number}\n",
            "trigger": { "type": "review", "repo": "o/here", "author": "approver", "state": "changes_requested" } })
    );
    assert!(d.out.borrow()[0].contains("\"triage\""));

    let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
    let a = args("add --name m --on schedule --at 09:00 --days mon,fri --cwd w --prompt-file f");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "m", "folder": { "type": "path", "path": "/here/w" }, "prompt": "file f",
            "trigger": { "type": "schedule", "at": "09:00", "days": ["mon", "fri"] } })
    );
}

#[tokio::test]
async fn edit_changes_only_what_its_options_say() {
    let d = daemon(json!({ "ok": true, "active": true, "automations": [triage()] }));
    automation_command(&args("edit triage --body  --state approved"), &io(&d))
        .await
        .unwrap();
    let r = asked(&d, "automation.update");
    assert_eq!(r["id"], "a1");
    assert_eq!(
        r["automation"]["trigger"],
        json!({ "type": "review", "repo": "o/r", "author": "approver", "state": "approved" })
    );
    assert_eq!(
        (
            r["automation"]["prompt"].clone(),
            r["automation"]["folder"]["type"].clone()
        ),
        (json!("p"), json!("worktree"))
    );

    // Another event starts without the conditions of the one before.
    let d = daemon(json!({ "ok": true, "active": true, "automations": [triage()] }));
    automation_command(&args("edit a1 --on checks --conclusion failure"), &io(&d))
        .await
        .unwrap();
    assert_eq!(
        asked(&d, "automation.update")["automation"]["trigger"],
        json!({ "type": "checks", "repo": "o/r", "conclusion": "failure" })
    );
}

#[tokio::test]
async fn wrong_options_are_refused_before_the_daemon_is_asked() {
    for wrong in [
        "add --name t --on review --worktree --cwd w --prompt p",
        "add --name t --on review --worktree",
        "add --name t --on review --conclusion failure --worktree --prompt p",
        "add --name t --on release --worktree --prompt p",
        "add --name t --on schedule --cwd w --prompt p",
        "add --name t --on review --worktree --prompt p --prompt q",
        "pause",
        "pause t --limit 3",
        "runs --limit many",
        "list --verbose",
    ] {
        let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
        assert!(automation_command(&args(wrong), &io(&d)).await.is_err(), "{wrong}");
        assert!(d.asked.borrow().iter().all(|r| r["op"] == "automation.list"), "{wrong}");
    }
}

#[tokio::test]
async fn pause_resume_remove_and_runs_ask_the_daemon() {
    let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
    for a in ["pause triage", "resume a1", "remove triage", "runs triage --limit 5"] {
        automation_command(&args(a), &io(&d)).await.unwrap();
    }
    let asked: Vec<Value> = d.asked.borrow().clone();
    assert_eq!(
        asked,
        [
            json!({ "op": "automation.set", "id": "triage", "enabled": false }),
            json!({ "op": "automation.set", "id": "a1", "enabled": true }),
            json!({ "op": "automation.remove", "id": "triage" }),
            json!({ "op": "automation.runs", "id": "triage", "limit": 5 }),
        ]
    );
}

#[tokio::test]
async fn add_and_edit_make_an_automation_of_a_review_requested_and_put_claude_in_chrome_on_and_off() {
    let d = daemon(json!({ "ok": true, "active": true, "reviewRequestActive": true, "automations": [] }));
    let a = args(
        "add --name epic-review --on review-request --repo o/e --reviewer @me --author bot --cwd e --chrome --prompt /epic-review",
    );
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "epic-review", "folder": { "type": "path", "path": "/here/e" }, "prompt": "/epic-review", "chrome": true,
            "trigger": { "type": "reviewRequest", "repo": "o/e", "reviewer": "@me", "author": "bot" } })
    );

    let epic = json!({ "id": "a2", "name": "epic-review", "folder": { "type": "path", "path": "/e" }, "prompt": "p", "chrome": true,
        "trigger": { "type": "reviewRequest", "repo": "o/e", "reviewer": "@me" } });
    // Changed: the same event keeps its conditions and Claude in Chrome unless told.
    let d = daemon(json!({ "ok": true, "active": true, "reviewRequestActive": true, "automations": [epic.clone()] }));
    automation_command(&args("edit a2 --author bot"), &io(&d))
        .await
        .unwrap();
    let r = asked(&d, "automation.update")["automation"].clone();
    assert_eq!(
        (r["trigger"].clone(), r["chrome"].clone()),
        (
            json!({ "type": "reviewRequest", "repo": "o/e", "reviewer": "@me", "author": "bot" }),
            json!(true)
        )
    );
    let d = daemon(json!({ "ok": true, "active": true, "reviewRequestActive": true, "automations": [epic] }));
    automation_command(&args("edit epic-review --chrome=false"), &io(&d))
        .await
        .unwrap();
    let r = asked(&d, "automation.update")["automation"].clone();
    assert!(r.get("chrome").is_none(), "{r}");
    assert_eq!(r["trigger"]["type"], "reviewRequest");

    let d = daemon(json!({ "ok": true, "active": true, "automations": [triage()] }));
    automation_command(&args("edit triage --chrome"), &io(&d))
        .await
        .unwrap();
    assert_eq!(asked(&d, "automation.update")["automation"]["chrome"], true);

    for wrong in [
        "add --name t --on review-request --state approved --worktree --prompt p",
        "add --name t --on review --reviewer me --worktree --prompt p",
        "add --name t --on review --chrome=yes --worktree --prompt p",
        "add --name t --on review --chrome --chrome --worktree --prompt p",
        "pause t --chrome",
    ] {
        let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
        assert!(automation_command(&args(wrong), &io(&d)).await.is_err(), "{wrong}");
        assert!(d.asked.borrow().iter().all(|r| r["op"] == "automation.list"), "{wrong}");
    }
}

#[tokio::test]
async fn add_and_edit_give_an_emoji_and_take_it_away() {
    let d = daemon(json!({ "ok": true, "automations": [] }));
    let a = args("add --name m --emoji 🔧 --on schedule --at 09:00 --cwd w --prompt p");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(asked(&d, "automation.add")["automation"]["emoji"], "🔧");

    let mut with_emoji = triage();
    with_emoji["emoji"] = json!("👀");
    let d = daemon(json!({ "ok": true, "automations": [with_emoji] }));
    automation_command(&args("edit triage --emoji 🩹"), &io(&d))
        .await
        .unwrap();
    let sent = asked(&d, "automation.update")["automation"].clone();
    assert_eq!(sent["emoji"], "🩹");
    assert_eq!(sent["trigger"], triage()["trigger"]);
    let d = daemon(json!({ "ok": true, "automations": [triage()] }));
    automation_command(&[s("edit"), s("triage"), s("--emoji"), s("")], &io(&d))
        .await
        .unwrap();
    assert_eq!(asked(&d, "automation.update")["automation"]["emoji"], "");
    // Not given: the daemon keeps the one there is.
    let d = daemon(json!({ "ok": true, "automations": [triage()] }));
    automation_command(&args("edit triage --name t2"), &io(&d))
        .await
        .unwrap();
    assert!(asked(&d, "automation.update")["automation"].get("emoji").is_none());
}

fn s(v: &str) -> String {
    v.to_string()
}

fn draft() -> Value {
    json!({ "id": "d1", "name": "朝のまとめ", "draft": true, "enabled": false, "emoji": "☀️", "chatSessionId": "c1" })
}

#[tokio::test]
async fn edit_defines_a_draft_with_all_of_its_definition_at_once() {
    let d = daemon(json!({ "ok": true, "automations": [draft()] }));
    let a = args("edit d1 --on schedule --at 09:00 --days mon,fri --cwd w --prompt /cur");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.update"),
        json!({ "op": "automation.update", "id": "d1", "automation": { "name": "朝のまとめ",
            "trigger": { "type": "schedule", "at": "09:00", "days": ["mon", "fri"] },
            "folder": { "type": "path", "path": "/here/w" }, "prompt": "/cur" } })
    );
    // Renamed only, it stays a draft: no definition is sent.
    let d = daemon(json!({ "ok": true, "automations": [draft()] }));
    automation_command(&args("edit 朝のまとめ --name 朝 --emoji 🌅"), &io(&d))
        .await
        .unwrap();
    assert_eq!(
        asked(&d, "automation.update")["automation"],
        json!({ "name": "朝", "emoji": "🌅" })
    );
    // A part of a definition is refused before the daemon is asked.
    for a in [
        "edit d1 --on schedule --at 09:00 --cwd w",
        "edit d1 --on schedule --at 09:00 --prompt p",
        "edit d1 --cwd w --prompt p",
        "edit d1 --chrome",
    ] {
        let d = daemon(json!({ "ok": true, "automations": [draft()] }));
        let e = automation_command(&args(a), &io(&d)).await.unwrap_err();
        assert!(e.contains("is a draft"), "{a}: {e}");
        assert!(d.asked.borrow().iter().all(|r| r["op"] == "automation.list"), "{a}");
    }
}

#[tokio::test]
async fn add_and_edit_make_an_automation_of_the_sessions_that_stop_in_a_folder() {
    let d = daemon(json!({ "ok": true, "automations": [] }));
    let a = args("add --name answer --on session --state ended --body ❓ --in epic --worktree --prompt {session}");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "answer", "folder": { "type": "worktree" }, "prompt": "{session}",
            "trigger": { "type": "session", "in": "/here/epic", "state": "ended", "body": "❓" } })
    );

    // Changed: the folder stays; made from one of GitHub's events, it has no repository.
    let answer = json!({ "id": "a3", "name": "answer", "folder": { "type": "worktree" }, "prompt": "p",
        "trigger": { "type": "session", "in": "/w", "state": "ended", "body": "❓" } });
    let d = daemon(json!({ "ok": true, "automations": [answer, triage()] }));
    automation_command(&[s("edit"), s("answer"), s("--state"), s("")], &io(&d))
        .await
        .unwrap();
    assert_eq!(
        asked(&d, "automation.update")["automation"]["trigger"],
        json!({ "type": "session", "in": "/w", "body": "❓" })
    );
    let d = daemon(json!({ "ok": true, "automations": [triage()] }));
    automation_command(&args("edit triage --on session --in w"), &io(&d))
        .await
        .unwrap();
    assert_eq!(
        asked(&d, "automation.update")["automation"]["trigger"],
        json!({ "type": "session", "in": "/here/w" })
    );
}

#[tokio::test]
async fn an_automation_of_the_sessions_that_stop_is_not_made_without_their_folder() {
    for (wrong, why) in [
        ("add --name t --on session --worktree --prompt p", "--in"),
        ("add --name t --on session --state question --cwd w --prompt p", "--in"),
        (
            "add --name t --on session --in w --repo o/r --worktree --prompt p",
            "--repo",
        ),
        (
            "add --name t --on session --in w --author me --worktree --prompt p",
            "--author",
        ),
        ("add --name t --on review --in w --worktree --prompt p", "--in"),
    ] {
        let d = daemon(json!({ "ok": true, "automations": [] }));
        let e = automation_command(&args(wrong), &io(&d)).await.unwrap_err();
        assert!(e.contains(why), "{wrong}: {e}");
        assert!(d.asked.borrow().is_empty(), "{wrong}");
    }
    // Taken away, it is as if not given.
    let d = daemon(json!({ "ok": true, "automations": [
        { "id": "a3", "name": "answer", "folder": { "type": "worktree" }, "prompt": "p", "trigger": { "type": "session", "in": "/w" } }
    ] }));
    let e = automation_command(&[s("edit"), s("answer"), s("--in"), s("")], &io(&d))
        .await
        .unwrap_err();
    assert!(e.contains("--in"), "{e}");
}

// 4rtofl/Gasho.Daemon#687, 5 and 6
#[tokio::test]
async fn checks_take_an_author_and_add_prints_whose_events_start_it() {
    let d = daemon(json!({ "ok": true, "active": true, "automations": [], "runsFor": "bot が立てた PR" }));
    automation_command(
        &args("add --name ci --on checks --author bot --worktree --prompt p"),
        &io(&d),
    )
    .await
    .unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"]["trigger"],
        json!({ "type": "checks", "repo": "o/here", "author": "bot" })
    );
    let shown: Value = serde_json::from_str(&d.out.borrow()[0]).unwrap();
    assert_eq!(
        (&shown["name"], &shown["runsFor"]),
        (&json!("ci"), &json!("bot が立てた PR"))
    );
}
