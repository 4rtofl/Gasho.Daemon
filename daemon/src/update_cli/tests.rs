// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon update` against a made-up daemon: its answers on the control socket are given in order, and the files of
// the layout (current, trial.json, rollback.json) are written as the daemons would.
use std::cell::RefCell;
use std::collections::VecDeque;

use super::*;
use crate::control::boxed;
use crate::install::{Layout, version_dir};
use crate::self_update::switch_to;

struct Daemon {
    /// The answers to daemon.status, in order; past the last, the last again. Err: nothing answers.
    statuses: RefCell<VecDeque<Result<Value, String>>>,
    /// The answer to daemon.update.
    started: Value,
    asked: RefCell<Vec<Value>>,
    /// The channels the latest release was looked up on.
    channels: RefCell<Vec<ReleaseChannel>>,
    out: RefCell<Vec<String>>,
    /// Run at each wait, as time goes by (the daemons write their files).
    tick: RefCell<Box<dyn FnMut()>>,
}

fn status(version: &str, home: &Layout, update: Value) -> Result<Value, String> {
    Ok(json!({ "ok": true, "version": version, "home": home.root, "update": update }))
}

fn updatable() -> Value {
    json!({ "canUpdate": true, "trialMs": 1000 })
}

fn progress(version: &str, step: &str) -> Value {
    json!({ "canUpdate": true, "trialMs": 1000, "progress": { "version": version, "step": step, "at": 5 } })
}

fn daemon(statuses: Vec<Result<Value, String>>) -> Daemon {
    Daemon {
        statuses: RefCell::new(statuses.into()),
        started: json!({ "ok": true }),
        asked: RefCell::new(Vec::new()),
        channels: RefCell::new(Vec::new()),
        out: RefCell::new(Vec::new()),
        tick: RefCell::new(Box::new(|| {})),
    }
}

fn io<'a>(d: &'a Daemon, latest: Result<Option<String>, String>) -> UpdateCliIo<'a> {
    UpdateCliIo {
        request: Box::new(move |req| {
            d.asked.borrow_mut().push(req.clone());
            let answer = if req["op"] == "daemon.update" {
                Ok(d.started.clone())
            } else {
                let mut s = d.statuses.borrow_mut();
                if s.len() > 1 {
                    s.pop_front().unwrap()
                } else {
                    s.front().cloned().unwrap()
                }
            };
            boxed(async move { answer })
        }),
        latest: Box::new(move |channel| {
            d.channels.borrow_mut().push(channel);
            let l = latest.clone();
            boxed(async move { l })
        }),
        out: Box::new(move |s| d.out.borrow_mut().push(s.to_string())),
        sleep: Box::new(move |_| {
            (d.tick.borrow_mut())();
            boxed(async {})
        }),
        now: Box::new(|| 10),
        install_command: "curl -fsSL https://r/install.sh | sh".into(),
        releases: "https://r".into(),
        log_hint: "journalctl --user -u gasho-daemon -n 100".into(),
        poll: Duration::from_secs(1),
        switch_wait: Duration::from_secs(30),
    }
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

fn installed(l: &Layout, v: &str) {
    std::fs::create_dir_all(version_dir(l, v)).unwrap();
}

#[tokio::test]
async fn a_daemon_that_does_not_run_as_the_service_is_not_updated_and_install_sh_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    let d = daemon(vec![Err(
        "gasho-daemon is not running: nothing answers on /x/control.sock".into(),
    )]);
    let e = update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await.unwrap_err();
    assert!(e.starts_with("gasho-daemon is not running"), "{e}");
    assert!(e.ends_with("\n  curl -fsSL https://r/install.sh | sh"), "{e}");

    let d = daemon(vec![status(
        "1.0.0",
        &l,
        json!({ "canUpdate": false, "reason": "常駐させずに動かしているので、Gasho からは更新できません。", "command": "curl … | sh" }),
    )]);
    let e = update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await.unwrap_err();
    assert_eq!(
        e,
        "常駐させずに動かしているので、Gasho からは更新できません。\n  curl … | sh"
    );
    assert_eq!(d.asked.borrow().len(), 1, "no update was asked for");

    for bad in [&["latest"][..], &["1.0"], &["1.0.1", "1.0.2"], &["--now"]] {
        assert!(update_command(&args(bad), &io(&d, Ok(None))).await.is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn without_a_version_it_takes_the_latest_release_and_without_one_it_says_to_name_the_version() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    let d = daemon(vec![status("1.0.1", &l, updatable())]);
    let e = update_command(&[], &io(&d, Ok(None))).await.unwrap_err();
    assert!(
        e.starts_with("no release is the latest yet at https://r/latest.json"),
        "{e}"
    );
    let e = update_command(
        &[],
        &io(&d, Err("https://r/latest.json を読めませんでした：HTTP 500".into())),
    )
    .await
    .unwrap_err();
    assert!(e.contains("HTTP 500"));

    // The latest runs already.
    assert_eq!(update_command(&[], &io(&d, Ok(Some("1.0.1".into())))).await, Ok(0));
    assert_eq!(*d.out.borrow(), vec!["gasho-daemon 1.0.1 runs already"]);
    // A daemon that does not say its channel (an older one, or no Gasho server said one) is on Beta.
    assert!(d.channels.borrow().iter().all(|c| *c == ReleaseChannel::Beta));
}

fn on_channel(version: &str, home: &Layout, channel: &str) -> Result<Value, String> {
    let mut s = status(version, home, updatable())?;
    s["channel"] = json!(channel);
    Ok(s)
}

#[tokio::test]
async fn on_stable_it_takes_the_stable_release_and_says_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    let d = daemon(vec![on_channel("1.0.1", &l, "stable")]);
    let e = update_command(&[], &io(&d, Ok(None))).await.unwrap_err();
    assert_eq!(
        e,
        "no release is Stable yet at https://r/stable/latest.json: name the version, as gasho-daemon update 1.2.3"
    );
    assert_eq!(update_command(&[], &io(&d, Ok(Some("1.0.1".into())))).await, Ok(0));
    assert_eq!(*d.out.borrow(), vec!["gasho-daemon 1.0.1 runs already"]);
    assert_eq!(*d.channels.borrow(), vec![ReleaseChannel::Stable; 2]);

    // The version Stable names, newer than the one that runs, is updated to.
    let d = daemon(vec![on_channel("1.0.1", &l, "stable"), Err("ended".into())]);
    *d.tick.borrow_mut() = Box::new({
        let l = l.clone();
        move || {
            installed(&l, "1.0.2");
            let _ = switch_to(&l, "1.0.2");
        }
    });
    let _ = update_command(&[], &io(&d, Ok(Some("1.0.2".into())))).await;
    assert_eq!(
        d.asked.borrow()[1],
        json!({ "op": "daemon.update", "version": "1.0.2" })
    );
    // A channel this version does not know is Beta.
    let d = daemon(vec![on_channel("1.0.1", &l, "nightly")]);
    assert_eq!(update_command(&[], &io(&d, Ok(Some("1.0.1".into())))).await, Ok(0));
    assert_eq!(*d.channels.borrow(), vec![ReleaseChannel::Beta]);
}

#[tokio::test]
async fn a_latest_release_older_than_the_version_that_runs_is_no_update_but_a_named_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    // Just after Stable was chosen: Stable's version is older than the one that runs.
    let d = daemon(vec![on_channel("1.2.0", &l, "stable")]);
    assert_eq!(update_command(&[], &io(&d, Ok(Some("1.1.9".into())))).await, Ok(0));
    assert_eq!(
        *d.out.borrow(),
        vec![
            "gasho-daemon 1.2.0 runs, which is newer than Stable release (1.1.9): it stays at 1.2.0 until a newer one is out"
        ]
    );
    assert_eq!(d.asked.borrow().len(), 1, "no update was asked for");
    // Not on Beta either.
    let d = daemon(vec![status("1.2.0", &l, updatable())]);
    assert!(update_command(&[], &io(&d, Ok(Some("1.10.0".into())))).await.is_ok());
    assert_eq!(d.asked.borrow()[1]["op"], "daemon.update", "1.10.0 is newer than 1.2.0");
    let d = daemon(vec![status("1.2.0", &l, updatable())]);
    assert_eq!(update_command(&[], &io(&d, Ok(Some("1.1.9".into())))).await, Ok(0));
    assert_eq!(d.asked.borrow().len(), 1, "no update was asked for");

    // A version named goes back to it, whatever the channel: the way back by hand.
    let d = daemon(vec![on_channel("1.2.0", &l, "stable"), Err("ended".into())]);
    let _ = update_command(&args(&["1.1.9"]), &io(&d, Ok(Some("1.2.0".into())))).await;
    assert_eq!(
        d.asked.borrow()[1],
        json!({ "op": "daemon.update", "version": "1.1.9" })
    );
    assert!(d.channels.borrow().is_empty(), "the latest was not looked up");
}

#[tokio::test]
async fn it_says_each_step_and_ends_with_0_once_the_new_version_is_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    installed(&l, "1.0.0");
    switch_to(&l, "1.0.0").unwrap();
    let d = daemon(vec![
        status("1.0.0", &l, updatable()),
        status("1.0.0", &l, progress("1.0.1", "install")),
        status("1.0.0", &l, progress("1.0.1", "install")),
        status("1.0.0", &l, progress("1.0.1", "check")),
        status("1.0.0", &l, progress("1.0.1", "wait")),
        status("1.0.0", &l, progress("1.0.1", "restart")),
    ]);
    // The daemon switched `current`; the new version is confirmed at once (no trial.json is left).
    let ll = l.clone();
    *d.tick.borrow_mut() = Box::new(move || {
        installed(&ll, "1.0.1");
        switch_to(&ll, "1.0.1").unwrap();
    });
    assert_eq!(update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await, Ok(0));
    assert_eq!(
        *d.out.borrow(),
        vec![
            "updating gasho-daemon 1.0.0 to 1.0.1",
            "installing gasho-daemon 1.0.1 (downloading it unless it is installed)",
            "checking that gasho-daemon 1.0.1 starts",
            "waiting for the inputs still to be typed into sessions",
            "switched to gasho-daemon 1.0.1; the service starts it",
            "waiting for gasho-daemon 1.0.1 to start and be confirmed (its trial takes 1 s; up to 121 s)",
            "gasho-daemon 1.0.1 runs and is confirmed",
        ]
    );
    assert_eq!(
        d.asked.borrow()[1],
        json!({ "op": "daemon.update", "version": "1.0.1" })
    );
}

#[tokio::test]
async fn a_failed_update_ends_with_1_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    let failed = json!({ "canUpdate": true, "trialMs": 1000,
        "failed": { "version": "1.0.1", "error": "… の SHA-256 が manifest.json と合いません", "at": 11 } });
    // A failure from before this update is not this one's.
    let old = json!({ "canUpdate": true, "trialMs": 1000,
        "failed": { "version": "1.0.1", "error": "old", "at": 9 }, "progress": { "version": "1.0.1", "step": "install", "at": 10 } });
    let d = daemon(vec![
        status("1.0.0", &l, updatable()),
        status("1.0.0", &l, old),
        status("1.0.0", &l, failed),
    ]);
    assert_eq!(update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await, Ok(1));
    assert_eq!(
        d.out.borrow().last().unwrap(),
        "gasho-daemon 1.0.0 did not update to 1.0.1: … の SHA-256 が manifest.json と合いません"
    );

    // Refused at once (an update under way, a version not from the releases).
    let mut d = daemon(vec![status("1.0.0", &l, updatable())]);
    d.started = json!({ "ok": false, "error": "1.0.2 に更新している途中です。" });
    let e = update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await.unwrap_err();
    assert_eq!(
        e,
        "gasho-daemon 1.0.0 did not update to 1.0.1: 1.0.2 に更新している途中です。"
    );
}

#[tokio::test]
async fn a_new_version_that_goes_back_by_itself_ends_with_1_and_one_not_settled_with_2() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    installed(&l, "1.0.0");
    switch_to(&l, "1.0.0").unwrap();
    // The daemon ends as it switches: nothing answers, and `current` is the new version, on trial.
    let d = daemon(vec![
        status("1.0.0", &l, updatable()),
        status("1.0.0", &l, progress("1.0.1", "check")),
        Err("gasho-daemon is not running".into()),
    ]);
    // The daemon switched as it reported "check" (the steps after it went unseen).
    installed(&l, "1.0.1");
    crate::self_update::begin_trial(&l, "1.0.0", "1.0.1", 11).unwrap();
    // Then the new version goes back by itself (it would switch `current` back, too).
    let ll = l.clone();
    *d.tick.borrow_mut() = Box::new(move || {
        std::fs::write(
            &ll.rollback_file,
            r#"{"from":"1.0.1","to":"1.0.0","error":"verification build: stopping 3 s after the start","at":20}"#,
        )
        .unwrap();
    });
    assert_eq!(update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await, Ok(1));
    let out = d.out.borrow().clone();
    assert!(
        out.contains(&"switched to gasho-daemon 1.0.1; the service starts it".to_string()),
        "{out:?}"
    );
    assert_eq!(
        out[out.len() - 2],
        "gasho-daemon 1.0.1 did not start well, so it went back to 1.0.0: verification build: stopping 3 s after the start"
    );
    assert_eq!(
        out[out.len() - 1],
        "see the log: journalctl --user -u gasho-daemon -n 100"
    );

    // The daemon never gets to the switch.
    std::fs::remove_file(&l.rollback_file).unwrap();
    switch_to(&l, "1.0.0").unwrap();
    let d = daemon(vec![
        status("1.0.0", &l, updatable()),
        status("1.0.0", &l, progress("1.0.1", "wait")),
    ]);
    assert_eq!(update_command(&args(&["1.0.1"]), &io(&d, Ok(None))).await, Ok(2));
    assert!(d.out.borrow().last().unwrap().contains("has not switched to 1.0.1 yet"));
}
