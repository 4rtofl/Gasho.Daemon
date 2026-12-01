// Updating gasho-daemon from Gasho (self-update.test.ts): the versions are installed with a fake npm (a shell script
// that "installs" a binary for this machine, or a lib/cli.js, that prints its version), in a layout in a temporary
// folder; nothing is downloaded and no process ends.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::*;
use crate::install::{binary_in, layout_in};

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
    std::fs::write(file, text).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// What the fake npm does.
#[derive(Default)]
struct Fake<'a> {
    /// npm fails as for a version that is not published.
    fail: bool,
    /// The installed gasho-daemon says this version instead.
    prints: Option<&'a str>,
    /// The binary goes at this path of the package instead of native/<this machine>/gasho-daemon.
    binary_at: Option<&'a str>,
    /// Only a lib/cli.js (the TypeScript gasho-daemon), which prints its version on Node.js.
    cli_only: bool,
}

/// A stand-in for npm: `install … <name>@<version>` makes the package in node_modules of the folder it runs in.
fn fake_npm(dir: &Path, f: Fake) -> String {
    let npm = dir.join(format!("npm-{}", rand_name()));
    let binary = f.binary_at.map_or_else(binary_path, str::to_string);
    let prints = f.prints.map_or_else(|| "$version".to_string(), str::to_string);
    let body = if f.fail {
        "echo 'npm error code E404' >&2\necho 'npm error 404 Not Found - GET https://npm.pkg.github.com/@4rtofl%2fgasho-daemon' >&2\necho 'npm error A complete log of this run can be found in: /x.log' >&2\nexit 1\n".to_string()
    } else if f.cli_only {
        format!(
            "mkdir -p \"node_modules/$name/lib\"\nprintf 'console.log(\"%s\");\\n' \"{prints}\" > \"node_modules/$name/lib/cli.js\"\n"
        )
    } else {
        format!(
            "b=\"node_modules/$name/{binary}\"\nmkdir -p \"$(dirname \"$b\")\"\nprintf '#!/bin/sh\\necho %s\\n' \"{prints}\" > \"$b\"\nchmod 755 \"$b\"\n"
        )
    };
    write_exec(
        &npm,
        &format!("#!/bin/sh\nfor a; do spec=$a; done\nname=${{spec%@*}}\nversion=${{spec##*@}}\n{body}"),
    );
    npm.to_string_lossy().into_owned()
}

fn rand_name() -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    N.fetch_add(1, Ordering::SeqCst).to_string()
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
    npm: String,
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
            npm: "npm-not-used".into(),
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
        npm: o.npm,
        node: "node".into(),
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
fn only_a_gasho_daemon_installed_by_service_install_and_run_as_its_service_can_be_updated_from_gasho() {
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

    let npx = updater(
        &e.layout,
        Opts {
            install: Some(Install::Npx),
            ..Opts::default()
        },
    );
    assert!(!npx.updater.info().can_update);
    assert_eq!(
        npx.updater.info().command.as_deref(),
        Some("npx @4rtofl/gasho-daemon@latest service install")
    );
    assert!(!npx.updater.start("0.15.0").ok);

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
        Some("npx @4rtofl/gasho-daemon@latest service install")
    );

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
async fn an_update_installs_the_version_beside_the_running_one_checks_it_switches_current_and_ends_for_the_service_to_start_it()
 {
    let e = setup();
    installed(&e.layout, "0.14.0");
    switch_to(&e.layout, "0.14.0").unwrap();
    let npm = fake_npm(e.dir.path(), Fake::default());
    let r = updater(
        &e.layout,
        Opts {
            npm: npm.clone(),
            ..Opts::default()
        },
    );
    r.updater.load();
    assert!(r.updater.start("0.15.0").ok);
    assert_eq!(
        r.updater.start("0.15.1").error.as_deref(),
        Some("0.15.0 に更新している途中です。")
    );
    assert_eq!(settled(&r).await, "exited");
    use DaemonUpdateStep::*;
    assert_eq!(steps(&r), vec![Some(Install), Some(Check), Some(Restart)]);
    assert_eq!(current_version(&e.layout).as_deref(), Some("0.15.0"));
    assert_eq!(
        std::fs::read_link(&e.layout.current).unwrap(),
        Path::new("versions/0.15.0")
    );
    assert_eq!(installed_versions(&e.layout, "node"), vec!["0.14.0", "0.15.0"]);
    // Nothing half-done is left in versions.
    assert_eq!(listing(&e.layout.versions), vec!["0.14.0", "0.15.0"]);
    // The new version is on trial: its starts are counted. The files are the TypeScript one's.
    let trial = read_trial(&e.layout.trial_file).unwrap();
    assert_eq!(
        (trial.from.as_str(), trial.to.as_str(), trial.starts),
        ("0.14.0", "0.15.0", 0)
    );
    let text = std::fs::read_to_string(&e.layout.trial_file).unwrap();
    assert!(text.starts_with("{\n  \"from\": \"0.14.0\",\n  \"to\": \"0.15.0\",\n  \"at\": "));
    assert!(text.ends_with(",\n  \"starts\": 0\n}\n"));
    let update = std::fs::read_to_string(&e.layout.update_file).unwrap();
    assert!(update.starts_with("{\n  \"from\": \"0.14.0\",\n  \"to\": \"0.15.0\",\n  \"at\": "));

    // The new version knows the one it replaced, to go back to; going back installs nothing, also while on trial.
    let next = updater(
        &e.layout,
        Opts {
            version: "0.15.0",
            npm: fake_npm(
                e.dir.path(),
                Fake {
                    fail: true,
                    ..Fake::default()
                },
            ),
            ..Opts::default()
        },
    );
    next.updater.load();
    let info = next.updater.info();
    assert_eq!(info.progress.map(|p| p.step), Some(Trial));
    assert_eq!(info.previous.as_deref(), Some("0.14.0"));
    assert_eq!(info.installed, Some(vec!["0.14.0".to_string()]));
    assert!(next.updater.start("0.14.0").ok);
    assert_eq!(settled(&next).await, "exited");
    assert_eq!(current_version(&e.layout).as_deref(), Some("0.14.0"));
    // The version on trial was replaced as if it had been confirmed: going back is on trial in turn.
    let back = read_trial(&e.layout.trial_file).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.15.0", "0.14.0"));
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
async fn a_failed_install_or_a_version_that_does_not_start_changes_nothing_and_says_why() {
    let e = setup();
    let l = &e.layout;
    installed(l, "0.14.0");
    switch_to(l, "0.14.0").unwrap();

    let not_found = updater(
        l,
        Opts {
            npm: fake_npm(
                e.dir.path(),
                Fake {
                    fail: true,
                    ..Fake::default()
                },
            ),
            ..Opts::default()
        },
    );
    not_found.updater.start("0.15.0");
    assert_eq!(settled(&not_found).await, "failed");
    let failed = last(&not_found).failed.unwrap();
    assert_eq!(failed.version, "0.15.0");
    assert!(
        failed
            .error
            .contains("npm で @4rtofl/gasho-daemon@0.15.0 を入れられませんでした"),
        "{}",
        failed.error
    );
    assert!(failed.error.contains("404 Not Found"));
    assert!(!failed.error.contains("A complete log of this run"));
    assert_eq!(last(&not_found).progress, None);
    assert_eq!(current_version(l).as_deref(), Some("0.14.0"));
    assert_eq!(listing(&l.versions), vec!["0.14.0"]);

    let wrong = updater(
        l,
        Opts {
            npm: fake_npm(
                e.dir.path(),
                Fake {
                    prints: Some("0.13.9"),
                    ..Fake::default()
                },
            ),
            ..Opts::default()
        },
    );
    wrong.updater.start("0.15.0");
    assert_eq!(settled(&wrong).await, "failed");
    assert_eq!(
        last(&wrong).failed.unwrap().error,
        "入れた gasho-daemon が 0.15.0 ではなく 0.13.9 でした。"
    );
    assert_eq!(current_version(l).as_deref(), Some("0.14.0"));
    let again = updater(l, Opts::default());
    again.updater.load();
    assert_eq!(again.updater.info().installed, Some(vec!["0.15.0".to_string()]));
}

#[tokio::test]
async fn an_update_waits_for_the_inputs_still_to_be_typed_and_gives_up_when_they_stay() {
    let e = setup();
    let l = &e.layout;
    installed(l, "0.14.0");
    switch_to(l, "0.14.0").unwrap();
    let npm = fake_npm(e.dir.path(), Fake::default());

    let left = Arc::new(AtomicUsize::new(3));
    let waits = updater(
        l,
        Opts {
            npm: npm.clone(),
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
    waits.updater.start("0.15.0");
    assert_eq!(settled(&waits).await, "exited");
    use DaemonUpdateStep::*;
    assert_eq!(
        steps(&waits),
        vec![Some(Install), Some(Check), Some(Wait), Some(Restart)]
    );

    switch_to(l, "0.14.0").unwrap();
    let stuck = updater(
        l,
        Opts {
            npm,
            waiting: Box::new(|| 2),
            wait: Duration::from_millis(50),
            ..Opts::default()
        },
    );
    stuck.updater.start("0.15.1");
    assert_eq!(settled(&stuck).await, "failed");
    assert!(
        last(&stuck)
            .failed
            .unwrap()
            .error
            .contains("送るのを待っている入力が 2 件残っているので、更新をやめました")
    );
    assert_eq!(current_version(l).as_deref(), Some("0.14.0"));
    assert!(
        binary_in(&version_dir(l, "0.15.1")).exists(),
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
async fn a_version_without_lib_cli_js_is_installed_when_it_has_the_binary_for_this_machine_once_the_services_file_starts_it()
 {
    let e = setup();
    let l = &e.layout;
    installed(l, "0.40.0");
    switch_to(l, "0.40.0").unwrap();
    let file = e.dir.path().join("gasho-daemon.service");
    let (now, before) = service_texts(l, &e.dir.path().to_string_lossy());
    let npm = fake_npm(e.dir.path(), Fake::default());
    let opts = |npm: String| Opts {
        version: "0.40.0",
        npm,
        service_file: Some(file.clone()),
        ..Opts::default()
    };

    // The service's file of the form before would start lib/cli.js, which is not there: refused before the switch.
    std::fs::write(&file, &before).unwrap();
    let refused = updater(l, opts(npm.clone()));
    refused.updater.start("0.41.0");
    assert_eq!(settled(&refused).await, "failed");
    let error = last(&refused).failed.unwrap().error;
    assert!(error.contains("0.41.0 には lib/cli.js が無いので"), "{error}");
    assert!(error.contains("npx @4rtofl/gasho-daemon@latest service install"));
    assert_eq!(current_version(l).as_deref(), Some("0.40.0"));

    std::fs::write(&file, &now).unwrap();
    // Neither lib/cli.js nor a binary for this machine: not installed.
    let other = updater(
        l,
        opts(fake_npm(
            e.dir.path(),
            Fake {
                binary_at: Some("native/plan9-mips/gasho-daemon"),
                ..Fake::default()
            },
        )),
    );
    other.updater.start("0.43.0");
    assert_eq!(settled(&other).await, "failed");
    let error = last(&other).failed.unwrap().error;
    assert!(
        error.contains("lib/cli.js も、このマシンの実行できる native/"),
        "{error}"
    );

    let r = updater(l, opts(npm));
    r.updater.start("0.41.0");
    assert_eq!(settled(&r).await, "exited");
    assert_eq!(current_version(l).as_deref(), Some("0.41.0"));
    assert_eq!(installed_versions(l, "node"), vec!["0.40.0", "0.41.0"]);
}

#[tokio::test]
async fn a_typescript_version_with_lib_cli_js_only_is_installed_and_checked_on_node() {
    // Going back to the TypeScript gasho-daemon from Gasho: its lib/cli.js runs on Node.js (skipped without node).
    if which("node").is_none() {
        return;
    }
    let e = setup();
    let l = &e.layout;
    installed(l, "0.42.0");
    switch_to(l, "0.42.0").unwrap();
    let npm = fake_npm(
        e.dir.path(),
        Fake {
            cli_only: true,
            ..Fake::default()
        },
    );
    let states = Arc::new(Mutex::new(Vec::new()));
    let s = states.clone();
    let exited = Arc::new(Mutex::new(None));
    let x = exited.clone();
    let u = Updater::new(UpdaterOptions {
        setup: UpdateSetup {
            install: Install::Managed {
                version: "0.42.0".into(),
            },
            layout: l.clone(),
            service: true,
            service_file: None,
        },
        version: "0.42.0".into(),
        npm,
        node: which("node").unwrap().to_string_lossy().into_owned(),
        waiting: Box::new(|| 0),
        changed: Box::new(move || s.lock().unwrap().push(())),
        exit: Box::new(move |c| *x.lock().unwrap() = Some(c)),
        trial_ms: TRIAL_MS,
        wait: Duration::from_secs(1),
        poll: Duration::from_millis(10),
        now: Box::new(now_ms),
    });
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
    assert!(cli_in(&version_dir(l, "0.41.0")).exists());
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
        version_dir(l, "0.12.0")
            .join("node_modules/@4rtofl/gasho-daemon/native/linux-x64/gasho-terminal-host")
            .display()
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
