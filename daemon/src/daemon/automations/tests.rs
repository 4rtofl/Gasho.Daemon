// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The automations run by the daemon against a fake gh (a script that prints a file and notes its arguments), with the
// start of a session recorded in its place (Automations::started).
use std::path::Path;
use std::sync::Arc;

use gasho_protocol::{AutomationSkip, GitHubRepo, HubToDaemon, Int, RegisteredRepo, RepoWorktree};
use serde_json::{Value, json};

use super::super::Daemon;
use super::super::trial::tests::{last_of, make};
use crate::automations::DAILY_LIMIT;
use crate::util::{iso_time, now_ms};

type Sent = tokio::sync::mpsc::UnboundedReceiver<String>;

/// A daemon of the state folder `dir`, whose gh prints `dir/answer.json`, with the repository o/r registered (its
/// worktree /w/1 has the branch feat/1).
fn daemon(dir: &Path) -> (Arc<Daemon>, Sent) {
    let gh = dir.join("gh");
    if !gh.exists() {
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{0}/gh-calls'\ncat '{0}/answer.json'\n",
                dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        answer(dir, json!({}));
    }
    let (d, sent) = make(dir);
    let mut d = Arc::into_inner(d).unwrap();
    d.cfg.gh_bin = gh.to_string_lossy().into_owned();
    *d.automations.started.lock().unwrap() = Some(Vec::new());
    d.state.lock().unwrap().registered_repos = vec![RegisteredRepo {
        path: "/w/main".into(),
        github: Some(GitHubRepo {
            owner: "O".into(),
            name: "R".into(),
            url: "https://github.com/O/R".into(),
        }),
        worktrees: vec![
            RepoWorktree {
                path: "/w/main".into(),
                branch: Some("main".into()),
            },
            RepoWorktree {
                path: "/w/1".into(),
                branch: Some("feat/1".into()),
            },
        ],
        error: None,
    }];
    (Arc::new(d), sent)
}

/// What gh answers from now on: `data` of its GraphQL.
fn answer(dir: &Path, data: Value) {
    std::fs::write(dir.join("answer.json"), json!({ "data": data }).to_string()).unwrap();
}

/// A pull request updated with these reviews.
fn pr_with_reviews(number: i64, branch: &str, reviews: Value) -> Value {
    json!({ "updated": { "nodes": [{
        "__typename": "PullRequest", "number": number, "title": "直す", "url": format!("https://github.com/O/R/pull/{number}"),
        "updatedAt": iso_time(now_ms()), "headRefName": branch, "isCrossRepository": false,
        "reviews": { "nodes": reviews }, "comments": { "nodes": [] },
    }] } })
}

fn review(id: &str, body: &str, at: i64) -> Value {
    json!({ "id": id, "url": "https://github.com/O/R/pull/12#r", "state": "COMMENTED", "body": body,
        "submittedAt": iso_time(at), "author": { "login": "approver" } })
}

async fn add(d: &Arc<Daemon>, automation: Value) -> Value {
    let r = d
        .on_automation_control("automation.add", &json!({ "automation": automation }))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    r["automation"].clone()
}

fn triage() -> Value {
    json!({ "name": "triage", "trigger": { "type": "review", "repo": "o/r", "author": "Approver", "body": "判定: ❌ Reject" },
        "folder": { "type": "worktree" }, "prompt": "/auto-review-triage {number}" })
}

fn started(d: &Daemon) -> Vec<(String, String, String)> {
    started_with_chrome(d)
        .into_iter()
        .map(|(c, n, p, _)| (c, n, p))
        .collect()
}

fn started_with_chrome(d: &Daemon) -> Vec<super::Started> {
    d.automations.started.lock().unwrap().clone().unwrap()
}

/// A pull request updated, opened by `author`, with these reviews requested ((id, of whom, when)); gh is logged in as
/// "me".
fn pr_with_requests(number: i64, author: &str, requests: &[(&str, &str, i64)]) -> Value {
    let nodes: Vec<Value> = requests
        .iter()
        .map(|(id, who, at)| {
            json!({ "id": id, "createdAt": iso_time(*at), "requestedReviewer": { "__typename": "User", "login": who } })
        })
        .collect();
    json!({ "viewer": { "login": "me" }, "updated": { "nodes": [{
        "__typename": "PullRequest", "number": number, "title": "Epic", "url": format!("https://github.com/O/R/pull/{number}"),
        "updatedAt": iso_time(now_ms()), "headRefName": "feat/1", "isCrossRepository": false, "author": { "login": author },
        "reviews": { "nodes": [] }, "comments": { "nodes": [] }, "timelineItems": { "nodes": nodes },
    }] } })
}

fn epic_review(chrome: bool) -> Value {
    let mut a = json!({ "name": "epic-review", "trigger": { "type": "reviewRequest", "repo": "o/r", "reviewer": "@me" },
        "folder": { "type": "path", "path": "/" }, "prompt": "/epic-review {number} {author}" });
    if chrome {
        a["chrome"] = json!(true);
    }
    a
}

fn runs(d: &Daemon) -> Vec<gasho_protocol::AutomationRun> {
    d.store().runs_of(None, 500)
}

#[tokio::test]
async fn a_review_that_matches_starts_a_session_in_its_pull_requests_worktree_once_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    add(&d, triage()).await;
    let soon = now_ms() + 1000;
    answer(
        dir.path(),
        pr_with_reviews(
            12,
            "feat/1",
            json!([
                review("R1", "判定: ✅ Accept", soon),
                review("R2", "判定: ❌ Reject です", soon)
            ]),
        ),
    );
    d.look_at_automations().await;
    assert_eq!(
        started(&d),
        [(
            "/w/1".to_string(),
            "triage #12".to_string(),
            "/auto-review-triage 12".to_string()
        )]
    );
    let calls = std::fs::read_to_string(dir.path().join("gh-calls")).unwrap();
    assert!(calls.contains("updated=repo:o/r updated:>="), "{calls}");

    // The same review again: nothing more, also from a gasho-daemon started again on the same state folder.
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 1);
    drop(d);
    let (d, _) = daemon(dir.path());
    d.look_at_automations().await;
    assert!(started(&d).is_empty());
    let r = runs(&d);
    assert_eq!(r.len(), 1);
    assert_eq!(
        (r[0].session_id.as_deref(), r[0].cwd.as_deref()),
        (Some("s1"), Some("/w/1"))
    );
    assert_eq!(r[0].event.number, Some(Int(12)));
    assert!(d.store().automations[0].last_run_at.is_some());
}

#[tokio::test]
async fn a_review_given_while_gasho_daemon_was_stopped_starts_a_session_once_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    add(&d, triage()).await;
    d.look_at_automations().await;
    drop(d);
    // Given after that read, while no gasho-daemon ran.
    answer(
        dir.path(),
        pr_with_reviews(12, "feat/1", json!([review("R3", "判定: ❌ Reject", now_ms() + 1000)])),
    );
    let (d, _) = daemon(dir.path());
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 1);
}

#[tokio::test]
async fn an_event_without_a_worktree_or_over_the_days_limit_is_let_pass_and_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    add(&d, triage()).await;
    let soon = now_ms() + 1000;
    answer(
        dir.path(),
        pr_with_reviews(13, "feat/none", json!([review("R4", "判定: ❌ Reject", soon)])),
    );
    d.look_at_automations().await;
    assert!(started(&d).is_empty());
    let r = runs(&d);
    assert_eq!(r[0].skipped, Some(AutomationSkip::NoWorktree));
    assert!(r[0].error.as_deref().unwrap().contains("feat/none"), "{:?}", r[0].error);

    // The sessions started today count up to the limit.
    {
        let mut s = d.store();
        for i in 0..DAILY_LIMIT {
            let mut run = r[0].clone();
            run.id = format!("x{i}");
            run.skipped = None;
            run.session_id = Some(format!("x{i}"));
            run.at = Int(now_ms());
            s.add_run(run);
        }
    }
    answer(
        dir.path(),
        pr_with_reviews(12, "feat/1", json!([review("R5", "判定: ❌ Reject", soon)])),
    );
    d.look_at_automations().await;
    assert!(started(&d).is_empty());
    assert_eq!(runs(&d)[0].skipped, Some(AutomationSkip::DailyLimit));
}

#[tokio::test]
async fn a_paused_automation_starts_nothing_and_resumed_starts_on_later_events_only() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    let a = add(&d, triage()).await;
    let id = a["id"].as_str().unwrap().to_string();
    d.on_hub_message(HubToDaemon::AutomationSet {
        request_id: "p".into(),
        id: id.clone(),
        enabled: false,
    });
    assert_eq!(last_of(&mut sent, "command.result")["result"]["ok"], true);
    let soon = now_ms() + 1000;
    answer(
        dir.path(),
        pr_with_reviews(12, "feat/1", json!([review("R6", "判定: ❌ Reject", soon)])),
    );
    d.look_at_automations().await;
    assert!(started(&d).is_empty() && runs(&d).is_empty());

    // Resumed after the review: the review was given while it was paused.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let r = d
        .on_automation_control("automation.set", &json!({ "id": "triage", "enabled": true }))
        .await;
    assert_eq!(r["automation"]["enabled"], true);
    d.look_at_automations().await;
    assert!(started(&d).is_empty());
}

#[tokio::test]
async fn the_list_is_told_and_the_gasho_servers_requests_are_answered_whatever_the_beta_features() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    add(&d, triage()).await;
    let list = d.on_automation_control("automation.list", &json!({})).await;
    assert_eq!(
        (list["active"].clone(), list["automations"].as_array().unwrap().len()),
        (json!(true), 1)
    );
    answer(
        dir.path(),
        pr_with_reviews(12, "feat/1", json!([review("R7", "判定: ❌ Reject", now_ms() + 1000)])),
    );
    // No Beta feature told (Stable): the list is told all the same, and the Gasho server's requests answered.
    let told = last_of(&mut sent, "automations");
    assert_eq!(told["automations"][0]["name"], "triage");
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 1);
    d.on_hub_message(HubToDaemon::AutomationRuns {
        request_id: "r2".into(),
        id: Some(told["automations"][0]["id"].as_str().unwrap().into()),
        limit: Some(Int(10)),
    });
    let r = last_of(&mut sent, "command.result");
    assert_eq!(r["result"]["automationRuns"][0]["sessionId"], "s1");
}

#[tokio::test]
async fn a_schedule_runs_once_for_the_last_time_passed_in_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let folder = dir.path().to_string_lossy().into_owned();
    add(
        &d,
        json!({ "name": "morning", "trigger": { "type": "schedule", "at": "00:00" },
            "folder": { "type": "path", "path": folder }, "prompt": "/status-brief" }),
    )
    .await;
    // Added two days before: the last midnight has passed since.
    d.store().automations[0].active_since = Int(now_ms() - 2 * 24 * 3600 * 1000);
    d.look_at_automations().await;
    d.look_at_automations().await;
    assert_eq!(
        started(&d),
        [(folder, "morning".to_string(), "/status-brief".to_string())]
    );
    // A schedule reads nothing on GitHub.
    assert!(!dir.path().join("gh-calls").exists());
}

#[tokio::test]
async fn a_session_that_cannot_start_is_recorded_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    // The real start: this daemon cannot make terminals.
    *d.automations.started.lock().unwrap() = None;
    add(&d, triage()).await;
    answer(
        dir.path(),
        pr_with_reviews(12, "feat/1", json!([review("R8", "判定: ❌ Reject", now_ms() + 1000)])),
    );
    d.look_at_automations().await;
    let r = runs(&d);
    assert_eq!(
        (r[0].skipped, r[0].session_id.as_deref()),
        (Some(AutomationSkip::LaunchFailed), None)
    );
    assert!(r[0].error.is_some());
}

#[tokio::test]
async fn an_error_of_github_is_told_on_the_automation_and_the_read_is_done_again() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(dir.path());
    add(&d, triage()).await;
    std::fs::write(
        dir.path().join("answer.json"),
        json!({ "errors": [{ "message": "Could not resolve to a Repository" }] }).to_string(),
    )
    .unwrap();
    d.look_at_automations().await;
    let told = last_of(&mut sent, "automations");
    assert!(
        told["automations"][0]["error"]
            .as_str()
            .unwrap()
            .contains("Could not resolve"),
        "{told}"
    );
    assert!(d.store().events.read.is_empty());
    answer(dir.path(), json!({}));
    d.look_at_automations().await;
    assert_eq!(last_of(&mut sent, "automations")["automations"][0].get("error"), None);
}

// A read of GitHub that lists a whole page goes on from the last one it listed: a review given before that on a pull
// request of the next page starts a session too, once.
#[tokio::test]
async fn a_review_on_a_pull_request_after_a_whole_page_starts_a_session_once() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    add(&d, triage()).await;
    // Made an hour ago; the events are of the last 50 minutes, as after gasho-daemon was stopped.
    let t0 = now_ms() - 50 * 60_000;
    d.store().automations[0].active_since = Int(t0 - 10 * 60_000);
    let page: Vec<Value> = (0..50)
        .map(|i| {
            json!({
                "__typename": "PullRequest", "number": 100 + i, "title": "x", "url": "https://github.com/O/R/pull/100",
                "updatedAt": iso_time(t0 + 60_000 + i * 1000), "headRefName": "main", "isCrossRepository": false,
                "reviews": { "nodes": [] }, "comments": { "nodes": [] },
            })
        })
        .collect();
    answer(dir.path(), json!({ "updated": { "nodes": page } }));
    d.look_at_automations().await;
    assert!(started(&d).is_empty());

    let mut next = pr_with_reviews(12, "feat/1", json!([review("R1", "判定: ❌ Reject", t0 + 10_000)]));
    next["updated"]["nodes"][0]["updatedAt"] = json!(iso_time(t0 + 200_000));
    answer(dir.path(), next);
    d.look_at_automations().await;
    d.look_at_automations().await;
    assert_eq!(
        started(&d),
        vec![("/w/1".into(), "triage #12".into(), "/auto-review-triage 12".into())]
    );
}

// The end of a pull request's checks is read anew each time, and its time moves on when a check ends again (run again)
// after the event was done with: it does not start a second session once the first time is forgotten, 8 days on.
#[tokio::test]
async fn checks_that_end_again_on_the_same_commit_do_not_start_a_session_again_days_after() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let a = add(
        &d,
        json!({ "name": "ci", "trigger": { "type": "checks", "repo": "o/r", "conclusion": "failure" },
        "folder": { "type": "worktree" }, "prompt": "/fix {number}" }),
    )
    .await;
    let now = now_ms();
    let day = 24 * 3600 * 1000;
    {
        let mut s = d.store();
        s.automations[0].active_since = Int(now - 9 * day);
        // Done with when its first check failed, a little over 8 days ago; another one ended 3 minutes later.
        s.events.done.insert(
            format!("{} checks:o/r#12@abc:failure", a["id"].as_str().unwrap()),
            now - 8 * day - 60_000,
        );
        s.events.read.insert("o/r".into(), now - 60_000);
    }
    answer(
        dir.path(),
        json!({ "open": { "nodes": [{
        "number": 12, "title": "x", "url": "https://github.com/O/R/pull/12", "headRefName": "feat/1", "isCrossRepository": false,
        "commits": { "nodes": [{ "commit": { "oid": "abc", "statusCheckRollup": { "state": "FAILURE",
            "contexts": { "nodes": [{ "__typename": "CheckRun", "completedAt": iso_time(now - 8 * day + 3 * 60_000) }] } } } }] }
    }] } }),
    );
    d.look_at_automations().await;
    assert!(started(&d).is_empty());
    assert!(runs(&d).is_empty());
}

#[tokio::test]
async fn a_review_requested_of_me_starts_a_session_once_for_each_request_with_claude_in_chrome() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let a = add(&d, epic_review(true)).await;
    assert_eq!(a["chrome"], true);
    assert_eq!(a["trigger"]["reviewer"], "@me");
    let soon = now_ms() + 1000;
    answer(dir.path(), pr_with_requests(5, "bot", &[("RR1", "me", soon)]));
    d.look_at_automations().await;
    assert_eq!(
        started_with_chrome(&d),
        [(
            "/".to_string(),
            "epic-review #5".to_string(),
            "/epic-review 5 bot".to_string(),
            true
        )]
    );
    let calls = std::fs::read_to_string(dir.path().join("gh-calls")).unwrap();
    assert!(calls.contains("withRequests=true"), "{calls}");
    let r = runs(&d);
    assert_eq!(
        (
            r[0].event.kind,
            r[0].event.reviewer.as_deref(),
            r[0].event.author.as_deref()
        ),
        (
            gasho_protocol::AutomationEventKind::ReviewRequest,
            Some("me"),
            Some("bot")
        )
    );

    // The same request read again: nothing more. Requested again: once more.
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 1);
    answer(
        dir.path(),
        pr_with_requests(5, "bot", &[("RR1", "me", soon), ("RR2", "me", soon + 1)]),
    );
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 2);
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 2);
}

#[tokio::test]
async fn a_review_requested_of_another_or_on_another_ones_pull_request_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let mut a = epic_review(false);
    a["trigger"]["author"] = json!("bot");
    add(&d, a).await;
    let soon = now_ms() + 1000;
    answer(dir.path(), pr_with_requests(5, "bot", &[("RR1", "other", soon)]));
    d.look_at_automations().await;
    answer(dir.path(), pr_with_requests(6, "person", &[("RR2", "me", soon)]));
    d.look_at_automations().await;
    assert!(started(&d).is_empty() && runs(&d).is_empty());
    // One that matches, without --chrome: started without Claude in Chrome.
    answer(dir.path(), pr_with_requests(7, "bot", &[("RR3", "me", soon)]));
    d.look_at_automations().await;
    assert!(!started_with_chrome(&d)[0].3);
}

#[tokio::test]
async fn the_reviews_requested_are_read_only_for_an_automation_of_a_review_requested() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    add(&d, triage()).await;
    let list = d.on_automation_control("automation.list", &json!({})).await;
    assert_eq!(list["reviewRequestActive"], true);
    let soon = now_ms() + 1000;
    answer(dir.path(), pr_with_requests(5, "bot", &[("RR1", "me", soon)]));
    d.look_at_automations().await;
    assert!(started(&d).is_empty() && runs(&d).is_empty());
    let calls = std::fs::read_to_string(dir.path().join("gh-calls")).unwrap();
    assert!(calls.contains("withRequests=false"), "{calls}");

    add(&d, epic_review(true)).await;
    d.look_at_automations().await;
    assert_eq!(started(&d).len(), 1);
    let calls = std::fs::read_to_string(dir.path().join("gh-calls")).unwrap();
    assert!(calls.contains("withRequests=true"), "{calls}");
}

#[tokio::test]
async fn claude_in_chrome_is_put_on_and_taken_off_an_automation() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let a = add(&d, triage()).await;
    assert!(a.get("chrome").is_none());
    let id = a["id"].as_str().unwrap().to_string();
    let mut on = triage();
    on["chrome"] = json!(true);
    let r = d
        .on_automation_control("automation.update", &json!({ "id": id, "automation": on }))
        .await;
    assert_eq!(r["automation"]["chrome"], true, "{r}");
    let r = d
        .on_automation_control("automation.update", &json!({ "id": id, "automation": triage() }))
        .await;
    assert!(r["automation"].get("chrome").is_none(), "{r}");
    let mut wrong = triage();
    wrong["chrome"] = json!("yes");
    let r = d
        .on_automation_control("automation.add", &json!({ "automation": wrong }))
        .await;
    assert_eq!(r["ok"], false);
}

// The session a run starts is marked as the automation's (SessionInfo.reactionId; launch/tests.rs has it kept).
#[test]
fn the_session_of_a_run_is_launched_marked_as_the_automations() {
    assert_eq!(
        super::launch_request("a1", "/w/1", "triage #12", false),
        json!({ "op": "session.launch", "cwd": "/w/1", "name": "triage #12", "reactionId": "a1" })
    );
    assert_eq!(super::launch_request("a1", "/w/1", "review", true)["chrome"], true);
}

// 4rtofl/Gasho.Epic#1424
#[tokio::test]
async fn a_title_that_starts_the_text_of_a_run_is_sent_without_its_leading_symbols() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let mut by_title = triage();
    by_title["name"] = json!("by-title");
    by_title["prompt"] = json!("{title} を見て");
    add(&d, by_title).await;
    add(&d, triage()).await;
    let mut data = pr_with_reviews(12, "feat/1", json!([review("R1", "判定: ❌ Reject", now_ms() + 1000)]));
    data["updated"]["nodes"][0]["title"] = json!(" !/ 直す");
    answer(dir.path(), data);
    d.look_at_automations().await;
    let mut prompts: Vec<String> = started(&d).into_iter().map(|(_, _, p)| p).collect();
    prompts.sort();
    assert_eq!(prompts, ["/auto-review-triage 12", "直す を見て"]);
}

// 4rtofl/Gasho.Epic#1424
#[tokio::test]
async fn an_automation_whose_text_starts_with_an_exclamation_mark_is_listed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _) = daemon(dir.path());
    let mut a = triage();
    a["prompt"] = json!("!git status {number}");
    let id = add(&d, a).await["id"].clone();
    drop(d);
    let (d, _) = daemon(dir.path());
    let r = d.on_automation_control("automation.list", &json!({})).await;
    assert_eq!(r["automations"].as_array().map(Vec::len), Some(1), "{r}");
    assert_eq!(r["automations"][0]["id"], id);
    assert_eq!(r["automations"][0]["prompt"], "!git status {number}");
    assert_eq!(r["automations"][0]["enabled"], true);
}
