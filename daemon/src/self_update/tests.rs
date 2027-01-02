// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Updating gasho-daemon from Gasho (self-update.test.ts): the versions are downloaded from a stand-in for the releases
// on 127.0.0.1 (release/fake.rs: releases whose gasho-daemon is a shell script that prints its version), into a layout
// in a temporary folder; no process ends.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::install::{binary_in, layout_in};
use crate::release::fake::{Answer, Contents, Server, release};

struct Env {
    dir: tempfile::TempDir,
    layout: Layout,
}

/// The service's file `service install` writes, which starts a version without lib/cli.js (the versions here have the
/// binary).
fn setup() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let layout = layout_in(&dir.path().join("daemon"));
    let (now, _) = service_texts(&layout, &dir.path().to_string_lossy());
    std::fs::write(dir.path().join("gasho-daemon.service"), now).unwrap();
    Env { dir, layout }
}

fn write_exec(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    crate::util::write_program(file, text);
}

/// A stand-in for the releases, with these.
fn serving(releases: Vec<(&str, Contents)>) -> Server {
    let s = Server::start();
    for (v, c) in releases {
        s.release(&release(v, c));
    }
    s
}

/// A version installed as an update would have installed it: the binary for this machine, which prints its version.
fn installed(layout: &Layout, version: &str) {
    write_exec(
        &binary_in(&version_dir(layout, version)),
        &format!("#!/bin/sh\necho {version}\n"),
    );
}

struct Opts<'a> {
    version: &'a str,
    install: Option<Install>,
    service: bool,
    releases: String,
    waiting: Box<dyn Fn() -> usize + Send + Sync>,
    wait: Duration,
    now: Option<i64>,
    service_file: Option<PathBuf>,
}

impl Default for Opts<'_> {
    fn default() -> Self {
        Opts {
            version: "0.14.0",
            install: None,
            service: true,
            releases: "http://127.0.0.1:9/not-used".into(),
            waiting: Box::new(|| 0),
            wait: Duration::from_secs(5),
            now: None,
            service_file: None,
        }
    }
}

struct Run {
    updater: Arc<Updater>,
    /// The update's state at each change.
    states: Arc<Mutex<Vec<DaemonUpdateInfo>>>,
    exited: Arc<Mutex<Option<i32>>>,
}

fn updater(layout: &Layout, o: Opts) -> Run {
    let states = Arc::new(Mutex::new(Vec::new()));
    let exited = Arc::new(Mutex::new(None));
    let me: Arc<std::sync::OnceLock<std::sync::Weak<Updater>>> = Arc::new(std::sync::OnceLock::new());
    let (s, m, e) = (states.clone(), me.clone(), exited.clone());
    let now = o.now;
    let u = Updater::new(UpdaterOptions {
        setup: UpdateSetup {
            install: o.install.unwrap_or(Install::Managed {
                version: o.version.into(),
            }),
            layout: layout.clone(),
            service: o.service,
            service_file: o
                .service_file
                .or_else(|| Some(layout.root.parent().unwrap().join("gasho-daemon.service"))),
        },
        version: o.version.into(),
        node: "node".into(),
        releases: o.releases,
        waiting: o.waiting,
        changed: Box::new(move || {
            if let Some(u) = m.get().and_then(std::sync::Weak::upgrade) {
                s.lock().unwrap().push(u.info());
            }
        }),
        exit: Box::new(move |code| *e.lock().unwrap() = Some(code)),
        trial_ms: TRIAL_MS,
        wait: o.wait,
        poll: Duration::from_millis(10),
        now: Box::new(move || now.unwrap_or_else(now_ms)),
    });
    let _ = me.set(Arc::downgrade(&u));
    Run {
        updater: u,
        states,
        exited,
    }
}

/// Waits until the update has ended, by failing or by ending the process.
async fn settled(r: &Run) -> &'static str {
    for _ in 0..1000 {
        if let Some(code) = *r.exited.lock().unwrap() {
            assert_eq!(code, UPDATE_EXIT_CODE);
            return "exited";
        }
        if r.states.lock().unwrap().last().is_some_and(|s| s.failed.is_some()) {
            return "failed";
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the update did not end");
}

fn last(r: &Run) -> DaemonUpdateInfo {
    r.states.lock().unwrap().last().cloned().unwrap()
}

fn steps(r: &Run) -> Vec<Option<DaemonUpdateStep>> {
    r.states
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.progress.as_ref().map(|p| p.step))
        .collect()
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn only_a_gasho_daemon_installed_by_install_sh_and_run_as_its_service_can_be_updated_from_gasho() {
    let e = setup();
    let repo = updater(
        &e.layout,
        Opts {
            install: Some(Install::Repo {
                program: "/r/target/release/gasho-daemon".into(),
            }),
            ..Opts::default()
        },
    );
    let info = repo.updater.info();
    assert!(!info.can_update);
    assert!(info.reason.unwrap().contains("git pull"));
    assert_eq!(info.command, None);

    let foreground = updater(
        &e.layout,
        Opts {
            service: false,
            ..Opts::default()
        },
    );
    let info = foreground.updater.info();
    assert!(!info.can_update);
    assert!(info.reason.unwrap().contains("常駐させずに"));
    assert_eq!(
        info.command.as_deref(),
        Some(crate::install::install_command().as_str())
    );
    assert!(!foreground.updater.start("0.15.0").ok);

    let r = updater(&e.layout, Opts::default());
    assert_eq!(
        serde_json::to_value(r.updater.info()).unwrap(),
        json!({ "canUpdate": true, "trialMs": 60_000 })
    );
    let start = |v: &str| {
        let res = r.updater.start(v);
        (res.ok, res.error)
    };
    assert_eq!(start("latest"), (false, Some("版の指定が正しくありません。".into())));
    assert_eq!(start("0.14.0"), (false, Some("すでに 0.14.0 で動いています。".into())));
}

#[tokio::test]
async fn an_update_downloads_the_version_beside_the_running_one_checks_it_switches_current_and_ends_for_the_service_to_start_it()
 {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "an_update_downloads_the_version_beside_the_running_one_checks_it_switches_current_and_ends_for_the_service_to_start_it",
    ) {
        return;
    }
    let e = setup();
    installed(&e.layout, "1.14.0");
    switch_to(&e.layout, "1.14.0").unwrap();
    let server = serving(vec![("1.15.0", Contents::default())]);
    let r = updater(
        &e.layout,
        Opts {
            version: "1.14.0",
            releases: server.base.clone(),
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.start("1.15.0").ok);
    assert_eq!(
        r.updater.start("1.15.1").error.as_deref(),
        Some("1.15.0 に更新している途中です。")
    );
    assert_eq!(settled(&r).await, "exited");
    use DaemonUpdateStep::*;
    assert_eq!(steps(&r), vec![Some(Install), Some(Check), Some(Restart)]);
    // The manifest, then the tarball through the redirects.
    let asked = server.asked();
    assert_eq!(asked[0], "/daemon/1.15.0/manifest.json");
    assert_eq!(asked.len(), 4, "{asked:?}");
    assert_eq!(current_version(&e.layout).as_deref(), Some("1.15.0"));
    assert_eq!(
        std::fs::read_link(&e.layout.current).unwrap(),
        Path::new("versions/1.15.0")
    );
    assert_eq!(installed_versions(&e.layout, "node"), vec!["1.14.0", "1.15.0"]);
    // Flat, as install.sh puts a release, with the link for the TypeScript skills; nothing half-done is left.
    let dir = version_dir(&e.layout, "1.15.0");
    assert!(crate::installer::whole_release(&dir));
    assert!(dir.join(crate::installer::TS_SKILLS_LINK).is_symlink());
    assert!(crate::install::executable(
        &dir.join(crate::installer::ts_program_link())
    ));
    assert_eq!(listing(&e.layout.versions), vec!["1.14.0", "1.15.0"]);
    // The new version is on trial: its starts are counted. The files are the TypeScript one's.
    let trial = read_trial(&e.layout.trial_file).unwrap();
    assert_eq!(
        (trial.from.as_str(), trial.to.as_str(), trial.starts),
        ("1.14.0", "1.15.0", 0)
    );
    let text = std::fs::read_to_string(&e.layout.trial_file).unwrap();
    assert!(text.starts_with("{\n  \"from\": \"1.14.0\",\n  \"to\": \"1.15.0\",\n  \"at\": "));
    assert!(text.ends_with(",\n  \"starts\": 0\n}\n"));
    let update = std::fs::read_to_string(&e.layout.update_file).unwrap();
    assert!(update.starts_with("{\n  \"from\": \"1.14.0\",\n  \"to\": \"1.15.0\",\n  \"at\": "));

    // The new version knows the one it replaced, to go back to; going back downloads nothing, also while on trial.
    let nothing = Server::start();
    let next = updater(
        &e.layout,
        Opts {
            version: "1.15.0",
            releases: nothing.base.clone(),
            ..Opts::default()
        },
    );
    next.updater.load();
    let info = next.updater.info();
    assert_eq!(info.progress.map(|p| p.step), Some(Trial));
    assert_eq!(info.previous.as_deref(), Some("1.14.0"));
    assert_eq!(info.installed, Some(vec!["1.14.0".to_string()]));
    assert!(next.updater.start("1.14.0").ok);
    assert_eq!(settled(&next).await, "exited");
    assert_eq!(nothing.asked(), Vec::<String>::new());
    assert_eq!(current_version(&e.layout).as_deref(), Some("1.14.0"));
    // The version on trial was replaced as if it had been confirmed: going back is on trial in turn.
    let back = read_trial(&e.layout.trial_file).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("1.15.0", "1.14.0"));
}

#[tokio::test]
async fn a_version_on_trial_counts_its_first_start_is_tried_again_after_a_stop_and_is_confirmed_after_its_check() {
    let e = setup();
    let l = &e.layout;
    for v in ["0.13.0", "0.14.0", "0.15.0"] {
        installed(l, v);
    }
    switch_to(l, "0.14.0").unwrap();
    begin_trial(l, "0.14.0", "0.15.0", 5).unwrap();
    std::fs::write(&l.update_file, r#"{"from":"0.14.0","to":"0.15.0","at":5}"#).unwrap();
    assert_eq!(current_version(l).as_deref(), Some("0.15.0"));
    let quiet = |_: &str| {};

    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 6), None);
    assert_eq!(read_trial(&l.trial_file).unwrap().starts, 1);
    // Stopped before gasho-daemon got going (main.rs): tried again, too.
    stopped_on_trial(l, "0.15.0");
    assert_eq!(read_trial(&l.trial_file).unwrap().starts, 0);
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 7), None);
    assert_eq!(read_trial(&l.trial_file).unwrap().starts, 1);
    let r = updater(
        l,
        Opts {
            version: "0.15.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.on_trial());
    assert_eq!(
        serde_json::to_value(r.updater.info().progress).unwrap(),
        json!({ "version": "0.15.0", "step": "trial", "at": 5 })
    );
    assert_eq!(r.updater.info().previous.as_deref(), Some("0.14.0"));
    // Started by hand rather than by the service: not on trial.
    let by_hand = updater(
        l,
        Opts {
            version: "0.15.0",
            service: false,
            ..Opts::default()
        },
    );
    by_hand.updater.load();
    assert!(!by_hand.updater.on_trial());

    // A stop is not a failure: the next start tries it again rather than going back.
    r.updater.stopped_on_trial();
    assert_eq!(read_trial(&l.trial_file).unwrap().starts, 0);
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 8), None);
    assert_eq!(current_version(l).as_deref(), Some("0.15.0"));

    r.updater.confirm().await;
    assert!(!r.updater.on_trial());
    assert!(!l.trial_file.exists());
    assert_eq!(r.updater.info().progress, None);
    assert_eq!(r.updater.info().previous.as_deref(), Some("0.14.0"));
    // The versions no longer used went (no process here runs from them); the one to go back to stays.
    assert_eq!(listing(&l.versions), vec!["0.14.0", "0.15.0"]);
    // Confirmed, its starts are no longer counted.
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 9), None);
    assert!(!l.trial_file.exists());
}

#[test]
fn a_gasho_daemon_probation_ms_that_is_no_length_of_time_or_over_an_hour_leaves_the_trial_at_its_default() {
    for v in ["", "soon", "0", "-5", "Infinity", "3600001", "3000000000"] {
        assert_eq!(trial_ms_of(Some(v)), TRIAL_MS, "{v}");
    }
    assert_eq!(trial_ms_of(None), TRIAL_MS);
    assert_eq!(trial_ms_of(Some("20000")), 20_000);
    assert_eq!(trial_ms_of(Some("3600000")), 3_600_000);
    // A fraction is rounded to whole milliseconds; one that rounds to 0 is no length of time.
    assert_eq!(trial_ms_of(Some("20000.6")), 20_001);
    assert_eq!(trial_ms_of(Some("1.5")), 2);
    assert_eq!(trial_ms_of(Some("0.4")), TRIAL_MS);
    assert_eq!(trial_ms_of(Some(" 30000 ")), 30_000);
}

#[tokio::test]
async fn a_version_on_trial_is_confirmed_even_when_the_versions_no_longer_used_cannot_be_removed() {
    let e = setup();
    let l = &e.layout;
    for v in ["0.13.0", "0.14.0", "0.15.0"] {
        installed(l, v);
    }
    switch_to(l, "0.14.0").unwrap();
    begin_trial(l, "0.14.0", "0.15.0", 5).unwrap();
    start_on_trial(l, "0.15.0", &|_| {}, 6);
    let r = updater(
        l,
        Opts {
            version: "0.15.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.on_trial());
    // 0.13.0 cannot be removed (EACCES): the process must not end for it, as its trial is over.
    std::fs::set_permissions(&l.versions, std::fs::Permissions::from_mode(0o555)).unwrap();
    r.updater.confirm().await;
    std::fs::set_permissions(&l.versions, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!r.updater.on_trial());
    assert!(!l.trial_file.exists());
    assert_eq!(r.updater.info().progress, None);
    assert_eq!(*r.exited.lock().unwrap(), None);
    assert!(version_dir(l, "0.13.0").exists());
}

#[test]
fn a_version_on_trial_that_ended_before_it_was_confirmed_goes_back_at_its_next_start_and_the_version_before_says_why_for_a_week()
 {
    let e = setup();
    let l = &e.layout;
    for v in ["0.14.0", "0.15.0"] {
        installed(l, v);
    }
    switch_to(l, "0.14.0").unwrap();
    begin_trial(l, "0.14.0", "0.15.0", 5).unwrap();
    let quiet = |_: &str| {};
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 6), None);
    let r = updater(
        l,
        Opts {
            version: "0.15.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    r.updater.record_failure("Cannot read properties of undefined");

    let logged = Mutex::new(Vec::new());
    let log = |s: &str| logged.lock().unwrap().push(s.to_string());
    assert_eq!(start_on_trial(l, "0.15.0", &log, 1000).as_deref(), Some("0.14.0"));
    assert_eq!(current_version(l).as_deref(), Some("0.14.0"));
    assert!(!l.trial_file.exists());
    assert!(!l.last_error_file.exists());
    assert!(
        logged
            .lock()
            .unwrap()
            .join("\n")
            .contains("0.15.0 did not start well; went back to 0.14.0")
    );
    assert_eq!(
        std::fs::read_to_string(&l.rollback_file).unwrap(),
        "{\n  \"from\": \"0.15.0\",\n  \"to\": \"0.14.0\",\n  \"error\": \"Cannot read properties of undefined\",\n  \"at\": 1000\n}\n"
    );
    let at = |now: i64| {
        let back = updater(
            l,
            Opts {
                now: Some(now),
                ..Opts::default()
            },
        );
        back.updater.load();
        back.updater
            .info()
            .rolled_back
            .map(|b| serde_json::to_value(b).unwrap())
    };
    assert_eq!(
        at(1000 + 3_600_000),
        Some(json!({ "from": "0.15.0", "to": "0.14.0", "error": "Cannot read properties of undefined", "at": 1000 }))
    );
    assert_eq!(at(1000 + 8 * 24 * 3_600_000), None);

    // One that ended without saying why (killed) goes back all the same.
    begin_trial(l, "0.14.0", "0.15.0", 2000).unwrap();
    start_on_trial(l, "0.15.0", &quiet, 2001);
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 3000).as_deref(), Some("0.14.0"));
    assert_eq!(
        at(3000).unwrap()["error"],
        "起動したあと、確かめが済む前に止まりました。"
    );

    // A trial of another version than current (a switch that did not finish) is forgotten.
    std::fs::write(&l.trial_file, r#"{"from":"0.14.0","to":"0.16.0","at":1,"starts":1}"#).unwrap();
    assert_eq!(start_on_trial(l, "0.14.0", &quiet, 1), None);
    assert!(!l.trial_file.exists());
    assert_eq!(current_version(l).as_deref(), Some("0.14.0"));

    // With the version before gone, there is nothing to go back to.
    begin_trial(l, "0.14.0", "0.15.0", 4000).unwrap();
    start_on_trial(l, "0.15.0", &quiet, 4001);
    std::fs::remove_dir_all(version_dir(l, "0.14.0")).unwrap();
    assert_eq!(start_on_trial(l, "0.15.0", &quiet, 4002), None);
    assert_eq!(current_version(l).as_deref(), Some("0.15.0"));
    assert!(!l.trial_file.exists());
}

#[test]
fn the_services_copy_is_of_the_version_current_links_to_through_an_update_its_trial_and_the_way_back() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "the_services_copy_is_of_the_version_current_links_to_through_an_update_its_trial_and_the_way_back",
    ) {
        return;
    }
    let e = setup();
    let l = &e.layout;
    for v in ["1.53.0", "1.54.0"] {
        installed(l, v);
    }
    switch_to(l, "1.53.0").unwrap();
    let quiet = |_: &str| {};
    // A start of the service on macOS by the agent of the form before (main.rs), until launchd loads it again: launchd
    // starts current's gasho-daemon, which puts its copy in place and runs it; the copy runs as it is, and takes the
    // trial. Returns the version the copy is and what its trial did.
    let start = |now: i64| {
        let program = std::fs::canonicalize(binary_in(&l.current)).unwrap();
        let copy = crate::install::place_service_copy(&program, l).unwrap().unwrap();
        assert_eq!(copy, l.service_copy);
        let copy = std::fs::canonicalize(&copy).unwrap();
        assert_eq!(crate::install::place_service_copy(&copy, l).unwrap(), None);
        let out = std::process::Command::new(&copy).output().unwrap();
        let version = String::from_utf8(out.stdout).unwrap().trim().to_string();
        let back = start_on_trial(l, &version, &quiet, now);
        (version, back)
    };
    assert_eq!(start(1), ("1.53.0".into(), None));
    let inode = |f: &Path| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(f).unwrap());
    let first = inode(&l.service_copy);

    // An update switches current; the new version is on trial.
    begin_trial(l, "1.53.0", "1.54.0", 5).unwrap();
    assert_eq!(start(6), ("1.54.0".into(), None));
    // Renamed over, not written in place: macOS kills a process whose program is written over.
    assert_ne!(inode(&l.service_copy), first);
    // It ended before it was confirmed: its next start goes back, and the version before runs from the copy.
    assert_eq!(start(1000), ("1.54.0".into(), Some("1.53.0".into())));
    assert_eq!(current_version(l).as_deref(), Some("1.53.0"));
    assert_eq!(start(1001), ("1.53.0".into(), None));
    assert!(!l.trial_file.exists());

    // Whatever switched current without a trial (the TypeScript one, an older 1.x), the copy follows it.
    switch_to(l, "1.54.0").unwrap();
    assert_eq!(start(2000), ("1.54.0".into(), None));
    // Nothing is left beside the copy.
    assert_eq!(
        listing(&l.root),
        ["current", "gasho-daemon", "rollback.json", "versions"]
    );

    // Where no copy can be made, nothing is left and the service runs from the version's folder.
    let nowhere = layout_in(&e.dir.path().join("not-there"));
    assert!(crate::install::place_service_copy(&binary_in(&version_dir(l, "1.53.0")), &nowhere).is_err());
    assert!(!nowhere.root.exists());
}

/// What the service's copy says it is.
fn copy_version(l: &Layout) -> String {
    let out = std::process::Command::new(&l.service_copy).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn the_copy_launchd_starts_becomes_the_version_current_links_to_through_an_update_its_trial_and_the_way_back() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "the_copy_launchd_starts_becomes_the_version_current_links_to_through_an_update_its_trial_and_the_way_back",
    ) {
        return;
    }
    use crate::install::{CopyStart, copy_start, place_service_copy};
    let e = setup();
    let l = &e.layout;
    for v in ["1.53.0", "1.54.0"] {
        installed(l, v);
    }
    switch_to(l, "1.53.0").unwrap();
    // `gasho-daemon install` puts the copy in place before launchd reads the agent that starts it.
    place_service_copy(&std::fs::canonicalize(binary_in(&l.current)).unwrap(), l).unwrap();
    let quiet = |_: &str| {};
    // A start of the service on macOS (main.rs): launchd starts the copy, always at the same path. Of another version
    // than `current`'s, the copy is replaced with current's gasho-daemon and run again from that path, which takes the
    // trial. Returns the version that runs and what its trial did.
    let start = |now: i64| {
        let mut version = copy_version(l);
        if let CopyStart::Replace(program) = copy_start(l, &version) {
            assert_eq!(place_service_copy(&program, l).unwrap(), Some(l.service_copy.clone()));
            version = copy_version(l);
        }
        assert_eq!(copy_start(l, &version), CopyStart::Run);
        let back = start_on_trial(l, &version, &quiet, now);
        (version, back)
    };
    assert_eq!(start(1), ("1.53.0".into(), None));

    // An update switches current and ends; launchd starts the copy of the version before, which becomes the new one.
    begin_trial(l, "1.53.0", "1.54.0", 5).unwrap();
    assert_eq!(start(6), ("1.54.0".into(), None));
    // It ended before it was confirmed: its next start goes back, and the copy becomes the version before.
    assert_eq!(start(1000), ("1.54.0".into(), Some("1.53.0".into())));
    assert_eq!(current_version(l).as_deref(), Some("1.53.0"));
    assert_eq!(start(1001), ("1.53.0".into(), None));
    assert!(!l.trial_file.exists());
    assert_eq!(
        std::fs::read(&l.service_copy).unwrap(),
        std::fs::read(binary_in(&version_dir(l, "1.53.0"))).unwrap()
    );
    // Nothing is left beside the copy.
    assert_eq!(
        listing(&l.root),
        ["current", "gasho-daemon", "rollback.json", "versions"]
    );
}

#[test]
fn the_copy_launchd_starts_runs_the_typescript_gasho_daemon_that_current_went_back_to_on_node() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "the_copy_launchd_starts_runs_the_typescript_gasho_daemon_that_current_went_back_to_on_node",
    ) {
        return;
    }
    use crate::install::{CopyStart, copy_start, place_service_copy};
    // Skipped without node.
    let Some(node) = which("node") else { return };
    let e = setup();
    let l = &e.layout;
    installed(l, "1.0.0");
    let cli = cli_in(&version_dir(l, "0.41.0"));
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, "console.log(\"0.41.0\", ...process.argv.slice(2));\n").unwrap();
    switch_to(l, "1.0.0").unwrap();
    place_service_copy(&std::fs::canonicalize(binary_in(&l.current)).unwrap(), l).unwrap();
    // Gone back to the TypeScript one: the copy, a 1.x, runs its lib/cli.js on the service's Node.js (main.rs).
    switch_to(l, "0.41.0").unwrap();
    let CopyStart::TypeScript(cli) = copy_start(l, &copy_version(l)) else {
        panic!("not the TypeScript one");
    };
    let out = std::process::Command::new(&node).arg(&cli).arg("run").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "0.41.0 run\n");
    // The copy stays the 1.x, for when current goes on to one again.
    assert_eq!(copy_version(l), "1.0.0");
}

#[tokio::test]
async fn once_not_on_trial_the_agent_of_the_form_before_is_rewritten_to_start_the_copy_from_launchds_next_load() {
    use crate::install::{copy_argv, managed_argv, place_service_copy};
    let e = setup();
    let l = &e.layout;
    for v in ["1.53.0", "1.54.0"] {
        installed(l, v);
    }
    switch_to(l, "1.54.0").unwrap();
    let home = e.dir.path().to_string_lossy().into_owned();
    let plist = |argv: &[String]| {
        crate::setup::launchd_plist(&crate::setup::ServiceInput {
            argv,
            cwd: &home,
            path: "/usr/bin:/bin",
            home: &home,
        })
    };
    let before = plist(&managed_argv("/usr/bin/node", l));
    let after = plist(&copy_argv(l));
    let file = e.dir.path().join("local.gasho.daemon.plist");
    let bak = e.dir.path().join("local.gasho.daemon.plist.bak");
    let read = |f: &Path| std::fs::read_to_string(f).unwrap();
    let opts = || Opts {
        version: "1.54.0",
        service_file: Some(file.clone()),
        ..Opts::default()
    };
    let settled_with = |o: Opts| {
        let r = updater(l, o);
        r.updater.load();
        r.updater.settle_service();
        r
    };
    std::fs::write(&file, &before).unwrap();

    // No copy to start (it could not be made): left as it is.
    settled_with(opts());
    assert_eq!(read(&file), before);
    place_service_copy(&std::fs::canonicalize(binary_in(&l.current)).unwrap(), l).unwrap();

    // On trial: left as it is, for a version gone back to that does not know the copy's form (1.110.0 and older).
    begin_trial(l, "1.53.0", "1.54.0", 1).unwrap();
    let r = settled_with(opts());
    assert!(r.updater.on_trial());
    assert_eq!(read(&file), before);
    // Confirmed: rewritten, the file before kept beside it. launchd reads it when it loads the agent again.
    r.updater.confirm().await;
    assert_eq!(read(&file), after);
    assert_eq!(read(&bak), before);

    // Not on trial, as the service: rewritten at its start.
    std::fs::write(&file, &before).unwrap();
    settled_with(opts());
    assert_eq!(read(&file), after);
    // Not as the service, or a file changed by hand: left as it is.
    std::fs::write(&file, &before).unwrap();
    settled_with(Opts {
        service: false,
        ..opts()
    });
    assert_eq!(read(&file), before);
    let by_hand = before.replace("<integer>5</integer>", "<integer>10</integer>");
    std::fs::write(&file, &by_hand).unwrap();
    settled_with(opts());
    assert_eq!(read(&file), by_hand);
}

#[test]
fn a_trial_the_typescript_gasho_daemon_wrote_is_read_and_a_failure_is_recorded_only_on_trial() {
    let e = setup();
    let l = &e.layout;
    // Not on trial: nothing is written.
    record_failure(l, "0.15.0", "boom", 1);
    assert!(!l.last_error_file.exists());
    std::fs::create_dir_all(&l.root).unwrap();
    // As JSON.stringify wrote it from TypeScript, with a fraction where a whole number is expected.
    std::fs::write(&l.trial_file, r#"{"from":"0.41.0","to":"0.15.0","at":12.6,"starts":1}"#).unwrap();
    assert_eq!(
        read_trial(&l.trial_file),
        Some(Trial {
            from: "0.41.0".into(),
            to: "0.15.0".into(),
            at: 13,
            starts: 1
        })
    );
    // Another version's trial: not this one's failure.
    record_failure(l, "0.16.0", "boom", 1);
    assert!(!l.last_error_file.exists());
    let long = "あ".repeat(2100);
    record_failure(l, "0.15.0", &long, 7);
    let last: Value = serde_json::from_str(&std::fs::read_to_string(&l.last_error_file).unwrap()).unwrap();
    assert_eq!(last["message"].as_str().unwrap().chars().count(), 2000);
    assert_eq!(last["at"], 7);
    // What is not a trial is none.
    std::fs::write(&l.trial_file, r#"{"from":"latest","to":"0.15.0"}"#).unwrap();
    assert_eq!(read_trial(&l.trial_file), None);
    std::fs::write(&l.trial_file, "{").unwrap();
    assert_eq!(read_trial(&l.trial_file), None);
}

#[tokio::test]
async fn a_failed_download_or_a_version_that_does_not_start_changes_nothing_and_says_why() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_failed_download_or_a_version_that_does_not_start_changes_nothing_and_says_why",
    ) {
        return;
    }
    let e = setup();
    let l = &e.layout;
    installed(l, "1.14.0");
    switch_to(l, "1.14.0").unwrap();
    let server = serving(vec![
        ("1.15.0", Contents::default()),
        (
            "1.15.1",
            Contents {
                prints: Some("1.13.9"),
                ..Contents::default()
            },
        ),
        (
            "1.15.2",
            Contents {
                no_terminal_host: true,
                ..Contents::default()
            },
        ),
        (
            "1.15.3",
            Contents {
                prints: Some("the token of Woodgrove"),
                ..Contents::default()
            },
        ),
    ]);
    let fails = |version: &'static str| {
        let r = updater(
            l,
            Opts {
                version: "1.14.0",
                releases: server.base.clone(),
                ..Opts::default()
            },
        );
        async move {
            assert!(r.updater.start(version).ok);
            assert_eq!(settled(&r).await, "failed", "{version}");
            let info = last(&r);
            assert_eq!(info.progress, None);
            let failed = info.failed.unwrap();
            assert_eq!(failed.version, version);
            // Nothing changed, and nothing is left beside the versions.
            assert_eq!(current_version(l).as_deref(), Some("1.14.0"));
            assert!(!l.trial_file.exists());
            assert!(
                listing(&l.versions).iter().all(|n| !n.starts_with('.')),
                "{:?}",
                listing(&l.versions)
            );
            failed.error
        }
    };

    let e1 = fails("1.16.0").await;
    assert_eq!(
        e1,
        format!(
            "gasho-daemon 1.16.0 のリリースがありません（{}/1.16.0/manifest.json が 404）。",
            server.base
        )
    );
    // The tarball: cut off, another one, missing.
    let tarball = release("1.15.0", Contents::default()).tarball;
    let half = tarball.len() / 2;
    server.tarball("1.15.0", Answer::Cut(tarball.clone(), half));
    let cut = fails("1.15.0").await;
    assert!(cut.contains(&format!("途中で切れました（{half} バイト）")), "{cut}");
    let mut other = tarball.clone();
    other[30] ^= 1;
    server.tarball("1.15.0", Answer::Body(other));
    assert!(
        fails("1.15.0")
            .await
            .contains("の SHA-256 が manifest.json と合いません")
    );
    server.tarball("1.15.0", Answer::Status(404));
    assert!(fails("1.15.0").await.contains("がありません（404）。"));
    assert_eq!(listing(&l.versions), vec!["1.14.0"]);
    // No tarball for this machine.
    let m = r#"{"version":"1.17.0","platforms":{"plan9-mips":{"file":"gasho-daemon-plan9-mips.tar.gz","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":1}}}"#;
    server.answer("/1.17.0/manifest.json", Answer::Body(m.as_bytes().to_vec()));
    assert_eq!(
        fails("1.17.0").await,
        format!(
            "gasho-daemon 1.17.0 には、このマシン（{}）のものがありません。",
            crate::install::machine()
        )
    );
    // Not a whole release.
    assert!(
        fails("1.15.2")
            .await
            .contains("gasho-terminal-host・claude-plugin/ がそろっていません")
    );
    // Not 1.x: the TypeScript one is on npm only, and another major version is not this one's to install.
    assert!(
        fails("0.41.0")
            .await
            .contains("は TS 版（npm の 0.x）で、この working server に入っていないので")
    );
    assert_eq!(
        fails("2.0.0").await,
        "gasho-daemon 2.0.0 は 1.x ではないので、この版からは更新できません。"
    );

    // Installed, but says another version: not switched to; it stays for the next try.
    assert_eq!(
        fails("1.15.1").await,
        "入れた gasho-daemon が 1.15.1 ではなく 1.13.9 でした。"
    );
    let again = updater(
        l,
        Opts {
            version: "1.14.0",
            ..Opts::default()
        },
    );
    again.updater.load();
    assert_eq!(again.updater.info().installed, Some(vec!["1.15.1".to_string()]));

    // 4rtofl/Gasho.Daemon#637: what it says in place of a version is not kept in the files of the log.
    let other = |said: &str| format!("入れた gasho-daemon が 1.15.3 ではなく {said} でした。");
    assert_eq!(fails("1.15.3").await, other("the token of Woodgrove"));
    crate::util::assert_logged(
        &format!("update to 1.15.3 failed: {}", other("the token of Woodgrove")),
        &format!("update to 1.15.3 failed: {}", other("…")),
    );
}

// 4rtofl/Gasho.Daemon#637: what an installed version prints as it fails may be anything.
#[tokio::test]
async fn why_an_installed_version_does_not_start_has_its_exit_code_in_the_files_of_the_log_and_not_what_it_printed() {
    use crate::util::{kept, shown};
    let e = setup();
    let dir = version_dir(&e.layout, "1.20.0");
    let why = async |script: &str| {
        write_exec(&binary_in(&dir), &format!("#!/bin/sh\n{script}\n"));
        check_version(&dir, "1.20.0", "node").await.unwrap_err()
    };
    let line = |why: &str| format!("入れた gasho-daemon 1.20.0 が起動しませんでした：{why}");
    let e = why("echo 'the token of Woodgrove' >&2; exit 3").await;
    assert_eq!(shown(&e), line("the token of Woodgrove"));
    assert_eq!(kept(&e), line("… (exit code 3)"));
    // Without a word of its own.
    let e = why("exit 4").await;
    assert!(shown(&e).starts_with(&line("Command failed: ")), "{e}");
    assert_eq!(kept(&e), line("… (exit code 4)"));
    // Another version is told of as it is.
    let e = why("echo 1.19.9").await;
    assert_eq!(e, "入れた gasho-daemon が 1.20.0 ではなく 1.19.9 でした。");
}

// 4rtofl/Gasho.Daemon#637: std quotes the text that could not be cut where it was asked to.
#[test]
fn a_panic_on_trial_that_quotes_a_text_is_told_whole_as_before_and_without_the_text_in_the_files_of_the_log() {
    const WHERE: &str = "byte index 1 is not a char boundary; it is inside '買' (bytes 0..3)";
    let e = setup();
    let l = &e.layout;
    for v in ["0.14.0", "0.15.0"] {
        installed(l, v);
    }
    switch_to(l, "0.14.0").unwrap();
    begin_trial(l, "0.14.0", "0.15.0", 5).unwrap();
    assert_eq!(start_on_trial(l, "0.15.0", &|_| {}, 6), None);
    let why = format!("{WHERE} of `買収する Trey の件`");
    record_failure(l, "0.15.0", &why, 7);
    let logged = Mutex::new(Vec::new());
    let log = |s: &str| logged.lock().unwrap().push(s.to_string());
    assert_eq!(start_on_trial(l, "0.15.0", &log, 1000).as_deref(), Some("0.14.0"));
    let logged = logged.into_inner().unwrap();
    let line = |why: &str| format!("0.15.0 did not start well; went back to 0.14.0: {why}");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(crate::util::shown(&logged[0]), line(&why));
    assert_eq!(crate::util::kept(&logged[0]), line(&format!("{WHERE}…")));
    // The person is told all of it.
    let back: Value = serde_json::from_str(&std::fs::read_to_string(&l.rollback_file).unwrap()).unwrap();
    assert_eq!(back["error"], json!(why));
}

// 4rtofl/Gasho.Epic#1626: the record was written after `current` was switched, so that an update said to have failed
// started the new version all the same, without the version to go back to.
#[tokio::test]
async fn an_update_whose_record_cannot_be_written_changes_nothing_and_the_next_start_is_of_the_same_version() {
    let e = setup();
    let l = &e.layout;
    installed(l, "1.14.0");
    installed(l, "1.15.0");
    switch_to(l, "1.14.0").unwrap();
    // A folder at the record's place: nothing is written there, nor renamed over it.
    std::fs::create_dir_all(l.update_file.join("x")).unwrap();
    let r = updater(
        l,
        Opts {
            version: "1.14.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.start("1.15.0").ok);
    assert_eq!(settled(&r).await, "failed");
    assert_eq!(current_version(l).as_deref(), Some("1.14.0"));
    assert_eq!(listing(&l.root), vec!["current", "update.json", "versions"]);
    assert_eq!(start_on_trial(l, "1.14.0", &|_| {}, 9), None);
    assert_eq!(current_version(l).as_deref(), Some("1.14.0"));
}

#[tokio::test]
async fn an_update_that_cannot_switch_leaves_the_records_of_the_one_before_and_its_trial() {
    let e = setup();
    let l = &e.layout;
    for v in ["1.13.0", "1.14.0", "1.15.0"] {
        installed(l, v);
    }
    switch_to(l, "1.14.0").unwrap();
    let update = "{\n  \"from\": \"1.13.0\",\n  \"to\": \"1.14.0\",\n  \"at\": 5\n}\n";
    let trial = "{\n  \"from\": \"1.13.0\",\n  \"to\": \"1.14.0\",\n  \"at\": 5,\n  \"starts\": 1\n}\n";
    std::fs::write(&l.update_file, update).unwrap();
    std::fs::write(&l.trial_file, trial).unwrap();
    // A folder where switch_to makes the link aside.
    std::fs::create_dir_all(l.root.join(format!("current.{}/x", std::process::id()))).unwrap();
    let r = updater(
        l,
        Opts {
            version: "1.14.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.start("1.15.0").ok);
    assert_eq!(settled(&r).await, "failed");
    assert_eq!(current_version(l).as_deref(), Some("1.14.0"));
    assert_eq!(std::fs::read_to_string(&l.update_file).unwrap(), update);
    assert_eq!(std::fs::read_to_string(&l.trial_file).unwrap(), trial);
    assert!(r.updater.on_trial());
    assert_eq!(last(&r).previous.as_deref(), Some("1.13.0"));
}

#[test]
fn a_record_that_cannot_be_written_whole_leaves_the_one_before() {
    const DIR: &str = "GASHO_TEST_UPDATE_RECORD_DIR";
    if let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) {
        record_update(&layout_in(&dir), "1.14.0", "1.15.0").unwrap_err();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(dir.path());
    record_update(&l, "1.13.0", "1.14.0").unwrap();
    let before = std::fs::read_to_string(&l.update_file).unwrap();
    let out = crate::util::test_again_with_little_room(
        module_path!(),
        "a_record_that_cannot_be_written_whole_leaves_the_one_before",
        0,
        false,
        (DIR, dir.path()),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
    assert_eq!(std::fs::read_to_string(&l.update_file).unwrap(), before);
    assert_eq!(listing(dir.path()), vec!["update.json"]);
}

#[tokio::test]
async fn an_update_waits_for_the_inputs_still_to_be_typed_and_gives_up_when_they_stay() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "an_update_waits_for_the_inputs_still_to_be_typed_and_gives_up_when_they_stay",
    ) {
        return;
    }
    let e = setup();
    let l = &e.layout;
    installed(l, "1.14.0");
    switch_to(l, "1.14.0").unwrap();
    let server = serving(vec![("1.15.0", Contents::default()), ("1.15.1", Contents::default())]);

    let left = Arc::new(AtomicUsize::new(3));
    let waits = updater(
        l,
        Opts {
            version: "1.14.0",
            releases: server.base.clone(),
            waiting: Box::new(move || {
                let n = left.load(Ordering::SeqCst);
                if n > 0 {
                    left.store(n - 1, Ordering::SeqCst);
                }
                n
            }),
            ..Opts::default()
        },
    );
    waits.updater.start("1.15.0");
    assert_eq!(settled(&waits).await, "exited");
    use DaemonUpdateStep::*;
    assert_eq!(
        steps(&waits),
        vec![Some(Install), Some(Check), Some(Wait), Some(Restart)]
    );

    switch_to(l, "1.14.0").unwrap();
    let stuck = updater(
        l,
        Opts {
            version: "1.14.0",
            releases: server.base.clone(),
            waiting: Box::new(|| 2),
            wait: Duration::from_millis(50),
            ..Opts::default()
        },
    );
    stuck.updater.start("1.15.1");
    assert_eq!(settled(&stuck).await, "failed");
    assert!(
        last(&stuck)
            .failed
            .unwrap()
            .error
            .contains("送るのを待っている入力が 2 件残っているので、更新をやめました")
    );
    assert_eq!(current_version(l).as_deref(), Some("1.14.0"));
    assert!(
        binary_in(&version_dir(l, "1.15.1")).exists(),
        "the installed version stays, for the next try"
    );
}

/// A service's file in the form `service install` writes now, and as the TypeScript one wrote it before 0.41.0.
fn service_texts(layout: &Layout, home: &str) -> (String, String) {
    let input = |argv: &[String]| {
        crate::setup::systemd_unit(&crate::setup::ServiceInput {
            argv,
            cwd: home,
            path: "/usr/bin:/bin",
            home,
        })
    };
    let now = crate::install::managed_argv("/usr/bin/node", layout);
    let before = vec![
        "/usr/bin/node".to_string(),
        cli_in(&layout.current).to_string_lossy().into_owned(),
    ];
    (input(&now), input(&before))
}

#[tokio::test]
async fn a_release_is_installed_from_the_typescript_one_only_once_the_services_file_starts_it() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_release_is_installed_from_the_typescript_one_only_once_the_services_file_starts_it",
    ) {
        return;
    }
    let e = setup();
    let l = &e.layout;
    installed(l, "0.41.0");
    switch_to(l, "0.41.0").unwrap();
    let file = e.dir.path().join("gasho-daemon.service");
    let (now, before) = service_texts(l, &e.dir.path().to_string_lossy());
    let server = serving(vec![("1.0.0", Contents::default())]);
    let opts = || Opts {
        version: "0.41.0",
        releases: server.base.clone(),
        service_file: Some(file.clone()),
        ..Opts::default()
    };

    // The service's file of the form before would start lib/cli.js, which a release has not: refused before the
    // switch (install.sh sets it up).
    std::fs::write(&file, &before).unwrap();
    let refused = updater(l, opts());
    refused.updater.start("1.0.0");
    assert_eq!(settled(&refused).await, "failed");
    let error = last(&refused).failed.unwrap().error;
    assert!(error.contains("1.0.0 には lib/cli.js が無いので"), "{error}");
    assert!(error.contains(&crate::install::install_command()));
    assert_eq!(current_version(l).as_deref(), Some("0.41.0"));

    std::fs::write(&file, &now).unwrap();
    let r = updater(l, opts());
    r.updater.start("1.0.0");
    assert_eq!(settled(&r).await, "exited");
    assert_eq!(current_version(l).as_deref(), Some("1.0.0"));
    assert_eq!(installed_versions(l, "node"), vec!["0.41.0", "1.0.0"]);

    // The agent that starts the copy (macOS) starts a release too.
    switch_to(l, "0.41.0").unwrap();
    let home = e.dir.path().to_string_lossy().into_owned();
    let copy = crate::setup::launchd_plist(&crate::setup::ServiceInput {
        argv: &crate::install::copy_argv(l),
        cwd: &home,
        path: "/usr/bin:/bin",
        home: &home,
    });
    std::fs::write(&file, &copy).unwrap();
    let c = updater(l, opts());
    c.updater.start("1.0.0");
    assert_eq!(settled(&c).await, "exited");
    assert_eq!(current_version(l).as_deref(), Some("1.0.0"));
}

#[tokio::test]
async fn going_back_to_the_typescript_version_install_sh_switched_from_runs_its_lib_cli_js_on_node() {
    // Gasho's "前の版に戻す" after install.sh: the TypeScript one stays in versions/ and its lib/cli.js runs on
    // Node.js; nothing is downloaded (skipped without node).
    let Some(node) = which("node") else { return };
    let e = setup();
    let l = &e.layout;
    installed(l, "1.0.0");
    let cli = cli_in(&version_dir(l, "0.41.0"));
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, "console.log(\"0.41.0\");\n").unwrap();
    switch_to(l, "1.0.0").unwrap();
    std::fs::write(&l.update_file, r#"{"from":"0.41.0","to":"1.0.0","at":1}"#).unwrap();
    let nothing = Server::start();
    let states = Arc::new(Mutex::new(Vec::new()));
    let s = states.clone();
    let exited = Arc::new(Mutex::new(None));
    let x = exited.clone();
    let u = Updater::new(UpdaterOptions {
        setup: UpdateSetup {
            install: Install::Managed {
                version: "1.0.0".into(),
            },
            layout: l.clone(),
            service: true,
            service_file: None,
        },
        version: "1.0.0".into(),
        node: node.to_string_lossy().into_owned(),
        releases: nothing.base.clone(),
        waiting: Box::new(|| 0),
        changed: Box::new(move || s.lock().unwrap().push(())),
        exit: Box::new(move |c| *x.lock().unwrap() = Some(c)),
        trial_ms: TRIAL_MS,
        wait: Duration::from_secs(1),
        poll: Duration::from_millis(10),
        now: Box::new(now_ms),
    });
    u.load();
    assert_eq!(u.info().previous.as_deref(), Some("0.41.0"));
    assert!(u.start("0.41.0").ok);
    for _ in 0..1000 {
        if exited.lock().unwrap().is_some() || u.info().failed.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(u.info().failed, None);
    assert_eq!(*exited.lock().unwrap(), Some(UPDATE_EXIT_CODE));
    assert_eq!(current_version(l).as_deref(), Some("0.41.0"));
    assert_eq!(nothing.asked(), Vec::<String>::new());
    let trial = read_trial(&l.trial_file).unwrap();
    assert_eq!((trial.from.as_str(), trial.to.as_str()), ("1.0.0", "0.41.0"));
}

#[test]
fn the_versions_no_longer_used_are_removed_but_not_the_one_to_go_back_to_nor_one_a_sessions_terminal_runs_from() {
    let e = setup();
    let l = &e.layout;
    for v in ["0.12.0", "0.13.0", "0.14.0", "0.15.0"] {
        installed(l, v);
    }
    std::fs::create_dir_all(l.versions.join(".0.16.0-123-abc")).unwrap();
    switch_to(l, "0.15.0").unwrap();
    std::fs::write(&l.update_file, r#"{"from":"0.14.0","to":"0.15.0","at":1}"#).unwrap();
    let terminal = format!(
        "{} --socket /x/y.sock",
        version_dir(l, "0.12.0").join("gasho-terminal-host").display()
    );
    let ps = ["/usr/bin/zsh", &terminal, ""].join("\n");
    assert_eq!(
        versions_in(l, &ps),
        ["0.12.0".to_string()]
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
    );

    let r = updater(
        l,
        Opts {
            version: "0.15.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert_eq!(r.updater.prune_with(&ps), vec!["0.13.0"]);
    assert_eq!(listing(&l.versions), vec!["0.12.0", "0.14.0", "0.15.0"]);
    assert_eq!(
        r.updater.info().installed,
        Some(vec!["0.12.0".to_string(), "0.14.0".to_string()])
    );
}

#[test]
fn a_version_installed_under_another_name_is_neither_offered_nor_gone_back_to_and_is_removed_once_unused() {
    let e = setup();
    let l = &e.layout;
    installed(l, "0.22.0");
    // As a version from before the GitHub organization was renamed lies: under another scope.
    let old = version_dir(l, "0.21.0").join("node_modules/@old-owner/gasho-daemon/lib/cli.js");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "console.log(\"0.21.0\");\n").unwrap();
    switch_to(l, "0.22.0").unwrap();
    std::fs::write(&l.update_file, r#"{"from":"0.21.0","to":"0.22.0","at":1}"#).unwrap();
    assert_eq!(installed_versions(l, "node"), vec!["0.22.0"]);
    let r = updater(
        l,
        Opts {
            version: "0.22.0",
            ..Opts::default()
        },
    );
    r.updater.load();
    assert_eq!(r.updater.info().previous, None);
    assert_eq!(r.updater.info().installed, None);
    let terminal = format!("node {}", old.display());
    assert_eq!(r.updater.prune_with(&terminal), Vec::<String>::new());
    assert_eq!(r.updater.prune_with(""), vec!["0.21.0"]);
    assert_eq!(listing(&l.versions), vec!["0.22.0"]);
}

#[test]
fn versions_compare_by_their_numbers() {
    use std::cmp::Ordering::*;
    assert_eq!(compare_versions("0.9.0", "0.10.0"), Less);
    assert_eq!(compare_versions("1.0.0", "0.99.99"), Greater);
    assert_eq!(compare_versions("0.41.0", "0.41.0"), Equal);
    assert_eq!(base36(0), "0");
    assert_eq!(base36(1_764_547_200_000), "mimdudc0");
}

/// The files of the layout the steps of tests/fixtures/update/steps.json compare: where `current` links, and
/// each file as it is (None when there is none). update.json's time is Date.now(), not given: it is made the steps'.
fn layout_state(l: &Layout, now: i64) -> Value {
    let current = std::fs::read_link(&l.current)
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let file = |p: &Path| std::fs::read_to_string(p).ok();
    let update = file(&l.update_file).map(|t| {
        let at = regex::Regex::new(r#""at": \d+"#).unwrap();
        at.replace(&t, format!("\"at\": {now}").as_str()).into_owned()
    });
    json!({
        "current": current,
        "files": {
            "update.json": update,
            "trial.json": file(&l.trial_file),
            "rollback.json": file(&l.rollback_file),
            "last-error.json": file(&l.last_error_file),
        }
    })
}

/// Puts `state` (layout_state's) in the layout.
fn put_state(l: &Layout, state: &Value) {
    let target = state["current"].as_str().unwrap();
    let _ = std::fs::remove_file(&l.current);
    std::os::unix::fs::symlink(target, &l.current).unwrap();
    for (name, file) in [
        ("update.json", &l.update_file),
        ("trial.json", &l.trial_file),
        ("rollback.json", &l.rollback_file),
        ("last-error.json", &l.last_error_file),
    ] {
        match state["files"][name].as_str() {
            Some(text) => std::fs::write(file, text).unwrap(),
            None => {
                let _ = std::fs::remove_file(file);
            }
        }
    }
}

fn update_steps() -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/update/steps.json"))
            .unwrap(),
    )
    .unwrap()
}

/// The links of a Rust release for the TypeScript gasho-daemon, as the steps were recorded with (the `release` of
/// steps.json): from the release's folder, for this machine.
fn release_links(fixture: &Value) -> Vec<(String, String)> {
    fixture["release"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(link, to)| {
            (
                link.replace("<machine>", &crate::install::machine()),
                to.as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// A release the installer puts has the links the steps of an update were recorded with: without the one at native/,
/// the TypeScript gasho-daemon gone back to from the Rust one does not see the Rust one installed (its programIn looks
/// only there and at lib/cli.js), and neither goes back to it nor shows it.
#[test]
fn a_release_the_installer_puts_has_the_links_the_typescript_one_sees_it_by() {
    let dir = tempfile::tempdir().unwrap();
    crate::installer::link_for_ts_skills(dir.path()).unwrap();
    for (link, to) in release_links(&update_steps()) {
        assert_eq!(
            std::fs::read_link(dir.path().join(&link)).ok(),
            Some(PathBuf::from(&to)),
            "{link}"
        );
    }
}

/// The steps of an update between the TypeScript gasho-daemon and the Rust one, recorded with the TypeScript one's own
/// functions (self-update.js of 0.41.0, on a layout holding both) by tests/compat/update/record.ts, which was removed
/// with the parity tests (#56): recording them again needs the TypeScript gasho-daemon, so steps.json is kept as it was
/// recorded, and is not recorded again. Each step the Rust gasho-daemon takes on a working server,
/// taken from the state the TypeScript one left before it, leaves the same files, and tells the same (Gasho.Daemon#31's
/// "同じにするもの" 6). The steps the TypeScript one takes are as recorded: it reads the same files the Rust one wrote.
#[test]
fn the_files_of_an_update_are_the_typescript_ones_step_by_step() {
    let fixture = update_steps();
    let (ts, rust) = (fixture["ts"].as_str().unwrap(), fixture["rust"].as_str().unwrap());
    let now = fixture["now"].as_i64().unwrap();
    let quiet = |_: &str| {};
    for run in fixture["runs"].as_array().unwrap() {
        let what = run["what"].as_str().unwrap();
        let e = setup();
        let l = &e.layout;
        // The TypeScript one as npm put it, and a Rust release as install.sh puts it.
        let package = version_dir(l, ts).join("node_modules/@4rtofl/gasho-daemon");
        std::fs::create_dir_all(package.join("lib")).unwrap();
        std::fs::write(package.join("lib/cli.js"), format!("console.log(\"{ts}\");\n")).unwrap();
        installed(l, rust);
        write_exec(&version_dir(l, rust).join("gasho-terminal-host"), "#!/bin/sh\n");
        for (link, to) in release_links(&fixture) {
            let link = version_dir(l, rust).join(link);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(to, &link).unwrap();
        }
        switch_to(l, run["start"].as_str().unwrap()).unwrap();
        let mut before = layout_state(l, now);
        for (i, step) in run["steps"].as_array().unwrap().iter().enumerate() {
            let said = step["what"].as_str().unwrap();
            let after = &step["after"];
            if step["by"] != "rust" {
                before = after.clone();
                continue;
            }
            put_state(l, &before);
            // The version on trial, which most steps are of.
            let to = read_trial(&l.trial_file).map(|t| t.to).unwrap_or_default();
            let info_of = |version: &str| {
                let r = updater(
                    l,
                    Opts {
                        version,
                        now: Some(now + 10_000),
                        ..Opts::default()
                    },
                );
                r.updater.load();
                let info = serde_json::to_value(r.updater.info()).unwrap();
                // What the TypeScript one recorded of it.
                json!({
                    "previous": info["previous"],
                    "rolledBack": info["rolledBack"],
                    "progress": info["progress"],
                    "installed": info["installed"],
                })
            };
            let result: Value = match i {
                0 => {
                    let (from, to) = if run["start"] == ts { (ts, rust) } else { (rust, ts) };
                    switch_on_trial(l, from, to, now).unwrap();
                    Value::Null
                }
                1 => json!(start_on_trial(l, &to, &quiet, now + 1)),
                2 => info_of(&to),
                3 => {
                    stopped_on_trial(l, &to);
                    Value::Null
                }
                4 => json!(start_on_trial(l, &to, &quiet, now + 2)),
                5 => {
                    record_failure(l, &to, "Cannot read properties of undefined", now + 3);
                    Value::Null
                }
                6 => json!(start_on_trial(l, &to, &quiet, now + 4)),
                7 => info_of(current_version(l).as_deref().unwrap()),
                _ => panic!("{what}: no step {i}"),
            };
            // What JSON.stringify leaves out.
            let recorded = step.get("result").cloned().unwrap_or(Value::Null);
            let result = match result {
                Value::Object(o) => Value::Object(o.into_iter().filter(|(_, v)| !v.is_null()).collect()),
                v => v,
            };
            assert_eq!(result, recorded, "{what}: {said}: what it tells");
            assert_eq!(layout_state(l, now), *after, "{what}: {said}: the files after it");
            before = after.clone();
        }
    }
}
