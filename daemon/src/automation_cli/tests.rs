// `gasho-daemon automation` against a made-up daemon that answers automation.list with `list` and the rest with ok.
use std::cell::RefCell;

use super::*;
use crate::control::boxed;

struct Daemon {
    list: Value,
    asked: RefCell<Vec<Value>>,
    out: RefCell<Vec<String>>,
    notes: RefCell<Vec<String>>,
}

fn daemon(list: Value) -> Daemon {
    Daemon {
        list,
        asked: RefCell::new(Vec::new()),
        out: RefCell::new(Vec::new()),
        notes: RefCell::new(Vec::new()),
    }
}

fn io(d: &Daemon) -> AutomationCliIo<'_> {
    AutomationCliIo {
        request: Box::new(move |req| {
            d.asked.borrow_mut().push(req.clone());
            let answer = if req["op"] == "automation.list" {
                d.list.clone()
            } else {
                json!({ "ok": true, "automation": req.get("automation") })
            };
            boxed(async move { Ok(answer) })
        }),
        read_file: Box::new(|f| Ok(format!("file {f}"))),
        read_stdin: Box::new(|_| Ok("/auto-review-triage {number}\n".into())),
        out: Box::new(move |s| d.out.borrow_mut().push(s.to_string())),
        note: Box::new(move |s| d.notes.borrow_mut().push(s.to_string())),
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
    let d = daemon(json!({ "ok": true, "active": false, "automations": [] }));
    let a = args("add --name triage --on review --author approver --state changes_requested --worktree --prompt -");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "triage", "folder": { "type": "worktree" }, "prompt": "/auto-review-triage {number}\n",
            "trigger": { "type": "review", "repo": "o/here", "author": "approver", "state": "changes_requested" } })
    );
    // Not active: said on stderr, the automation printed.
    assert!(d.notes.borrow()[0].contains("github-automations"));
    assert!(d.out.borrow()[0].contains("\"triage\""));

    let d = daemon(json!({ "ok": true, "active": true, "automations": [] }));
    let a = args("add --name m --on schedule --at 09:00 --days mon,fri --cwd w --prompt-file f");
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "m", "folder": { "type": "path", "path": "/here/w" }, "prompt": "file f",
            "trigger": { "type": "schedule", "at": "09:00", "days": ["mon", "fri"] } })
    );
    assert!(d.notes.borrow().is_empty());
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
    let d = daemon(json!({ "ok": true, "active": true, "reviewRequestActive": false, "automations": [] }));
    let a = args(
        "add --name epic-review --on review-request --repo o/e --reviewer @me --author bot --cwd e --chrome --prompt /epic-review",
    );
    automation_command(&a, &io(&d)).await.unwrap();
    assert_eq!(
        asked(&d, "automation.add")["automation"],
        json!({ "name": "epic-review", "folder": { "type": "path", "path": "/here/e" }, "prompt": "/epic-review", "chrome": true,
            "trigger": { "type": "reviewRequest", "repo": "o/e", "reviewer": "@me", "author": "bot" } })
    );
    // No automation of review-request is in the list the made-up daemon gives: nothing said.
    assert!(d.notes.borrow().is_empty());

    let epic = json!({ "id": "a2", "name": "epic-review", "folder": { "type": "path", "path": "/e" }, "prompt": "p", "chrome": true,
        "trigger": { "type": "reviewRequest", "repo": "o/e", "reviewer": "@me" } });
    // Listed while review-request-automations is not enabled: said on stderr.
    let d = daemon(json!({ "ok": true, "active": true, "reviewRequestActive": false, "automations": [epic.clone()] }));
    automation_command(&args("list"), &io(&d)).await.unwrap();
    assert!(d.notes.borrow()[0].contains("review-request-automations"));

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
    assert!(d.notes.borrow().is_empty());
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
