// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon install`: putting a release in place, the links, the line for PATH, taking over from the version before
// and how a trial is seen to end, in a layout in a temporary folder. The service manager is a stand-in: this machine's
// launchd and systemd are not touched.
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::install::{cli_in, layout_in, program_in};
use crate::self_update::{begin_trial, current_version, switch_to};

fn write_exec(file: &Path, text: &str) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A release as install.sh unpacks it: gasho-daemon (which says its version), gasho-terminal-host and claude-plugin/.
fn unpacked(dir: &Path, version: &str) {
    write_exec(&dir.join("gasho-daemon"), &format!("#!/bin/sh\necho {version}\n"));
    write_exec(&dir.join("gasho-terminal-host"), "#!/bin/sh\n");
    let skill = dir.join("claude-plugin/skills/launch-gasho-session/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(&skill, "skill\n").unwrap();
}

/// The TypeScript gasho-daemon as its `service install` put it in `versions`.
fn typescript(layout: &Layout, version: &str) {
    let cli = cli_in(&version_dir(layout, version));
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&cli, format!("console.log(\"{version}\");\n")).unwrap();
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn install_takes_a_registration_or_nothing() {
    assert_eq!(parse_args(&[], None), Ok(InstallArgs::default()));
    let registration = InstallArgs {
        server: Some("http://g:7740".into()),
        code: Some("123456".into()),
        name: Some("box".into()),
        allow_http: false,
    };
    let server = args(&["--server", "http://g:7740", "--name", "box"]);
    let both = [server.clone(), args(&["--code", "123456"])].concat();
    assert_eq!(parse_args(&both, None), Ok(registration.clone()));
    // The code of the environment, when there is none in the arguments.
    assert_eq!(parse_args(&server, Some("123456".into())), Ok(registration.clone()));
    assert_eq!(parse_args(&both, Some("654321".into())), Ok(registration.clone()));
    assert!(parse_args(&[], Some("123456".into())).is_err());
    // 4rtofl/Gasho.Daemon#389, 4: --allow-http takes no value, with the code in either place.
    let allowed = InstallArgs {
        allow_http: true,
        ..registration
    };
    let allow = args(&["--allow-http"]);
    assert_eq!(parse_args(&[allow.clone(), both].concat(), None), Ok(allowed.clone()));
    assert_eq!(
        parse_args(&[allow.clone(), server].concat(), Some("123456".into())),
        Ok(allowed)
    );
    assert!(parse_args(&allow, Some("123456".into())).is_err());
    for bad in [
        &["--server", "http://g:7740"][..],
        &["--code", "1"],
        &["--name", "box"],
        &["--allow-http"],
        &["--server", "--code", "1"],
        &["--code"],
        &["--version", "1.0.0"],
    ] {
        assert!(parse_args(&args(bad), None).is_err(), "{bad:?}");
    }
}

#[test]
fn a_release_is_copied_flat_into_its_folder_through_a_hidden_one_with_the_link_for_the_typescript_skills() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_release_is_copied_flat_into_its_folder_through_a_hidden_one_with_the_link_for_the_typescript_skills",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("unpacked");
    unpacked(&from, "1.0.0");
    let l = layout_in(&dir.path().join("daemon"));

    let placed = place_release(&l, "1.0.0", &from).unwrap();
    assert_eq!(placed, version_dir(&l, "1.0.0"));
    // Nothing hidden is left.
    assert_eq!(listing(&l.versions), vec!["1.0.0"]);
    assert_eq!(
        listing(&placed),
        vec!["claude-plugin", "gasho-daemon", "gasho-terminal-host", "node_modules"]
    );
    assert!(
        placed
            .join("claude-plugin/skills/launch-gasho-session/SKILL.md")
            .is_file()
    );
    let mode = std::fs::metadata(placed.join("gasho-terminal-host"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(
        program_in(&placed, "node"),
        Some(vec![binary_in(&placed).to_string_lossy().into_owned()])
    );

    // What the TypeScript skills call through `current` runs the release's gasho-daemon.
    switch_to(&l, "1.0.0").unwrap();
    let skills = l.current.join("node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon");
    assert_eq!(
        std::fs::read_link(&skills).unwrap(),
        Path::new("../../../../gasho-daemon")
    );
    let out = std::process::Command::new(&skills).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1.0.0\n");
    // And it is not taken for the TypeScript one's package.
    assert!(!cli_in(&placed).exists());
}

/// A TypeScript version gone back to from a release takes the release for installed by its program at
/// node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon (`binaryIn` in its install.ts): without it, it would
/// neither go back to the release when its trial fails nor show it as the previous version (Gasho.Daemon#37). Which
/// links a release has and where they point, as the steps of an update were recorded with, the test in
/// self_update/tests.rs compares (`a_release_the_installer_puts_has_the_links_the_typescript_one_sees_it_by`); here, that
/// a placed release has the one at native/, which runs the release's gasho-daemon.
#[test]
fn a_placed_release_has_the_program_where_the_typescript_one_looks_for_it() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_placed_release_has_the_program_where_the_typescript_one_looks_for_it",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("unpacked");
    unpacked(&from, "1.0.0");
    let l = layout_in(&dir.path().join("daemon"));
    let placed = place_release(&l, "1.0.0", &from).unwrap();

    let m = crate::install::machine();
    let link = placed.join(format!("node_modules/@4rtofl/gasho-daemon/native/{m}/gasho-daemon"));
    assert_eq!(link, placed.join(ts_program_link()));
    // fs.accessSync(binaryIn(dir), X_OK) holds, and it runs the release's gasho-daemon.
    let runs = |link: &Path| {
        assert!(crate::install::executable(link));
        let out = std::process::Command::new(link).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1.0.0\n");
    };
    runs(&link);

    // A release put in place before the link was made (1.0.9 and older) gets it from `gasho-daemon install`.
    std::fs::remove_dir_all(placed.join("node_modules")).unwrap();
    place_release(&l, "1.0.0", &from).unwrap();
    runs(&link);
    assert!(placed.join(TS_SKILLS_LINK).is_symlink());
}

#[test]
fn a_whole_release_in_place_is_kept_and_a_half_one_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(&dir.path().join("daemon"));
    let from = dir.path().join("unpacked");
    unpacked(&from, "1.0.0");

    // Installed already (it may run the sessions' terminals): kept as it is, even from another unpacked release.
    let there = version_dir(&l, "1.0.0");
    unpacked(&there, "1.0.0-there");
    place_release(&l, "1.0.0", &from).unwrap();
    assert_eq!(
        std::fs::read_to_string(binary_in(&there)).unwrap(),
        "#!/bin/sh\necho 1.0.0-there\n"
    );
    assert!(there.join(TS_SKILLS_LINK).is_symlink());

    // Run from versions/<version> itself (gasho-daemon install from the installed one): nothing is copied.
    assert_eq!(place_release(&l, "1.0.0", &there).unwrap(), there);

    // Half a release (by hand, or cut short) is replaced.
    std::fs::remove_dir_all(there.join("claude-plugin")).unwrap();
    place_release(&l, "1.0.0", &from).unwrap();
    assert!(there.join("claude-plugin").is_dir());
    assert_eq!(
        std::fs::read_to_string(binary_in(&there)).unwrap(),
        "#!/bin/sh\necho 1.0.0\n"
    );

    // Not from a release: nothing changes.
    let bare = dir.path().join("bare");
    write_exec(&bare.join("gasho-daemon"), "#!/bin/sh\n");
    let error = place_release(&l, "1.1.0", &bare).unwrap_err();
    assert!(error.contains("no whole release"), "{error}");
    assert_eq!(listing(&l.versions), vec!["1.0.0"]);
}

#[test]
fn the_link_in_local_bin_goes_to_current_and_a_file_there_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let l = layout_in(&dir.path().join("daemon"));
    let link = home.join(".local/bin/gasho-daemon");

    assert_eq!(link_bin(&l, &home).unwrap(), BinLink::Linked(link.clone()));
    assert_eq!(std::fs::read_link(&link).unwrap(), l.current.join("gasho-daemon"));
    // Again: as it is.
    assert_eq!(link_bin(&l, &home).unwrap(), BinLink::Linked(link.clone()));
    // A link elsewhere (an old install) is replaced.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("/old/gasho-daemon", &link).unwrap();
    link_bin(&l, &home).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), l.current.join("gasho-daemon"));
    assert_eq!(listing(&home.join(".local/bin")), vec!["gasho-daemon"]);
    // A file that is no link: left.
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, "mine").unwrap();
    assert_eq!(link_bin(&l, &home).unwrap(), BinLink::Taken(link.clone()));
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "mine");
}

#[test]
fn local_bin_is_put_on_path_once_in_the_file_of_the_login_shell() {
    let home = Path::new("/h");
    assert!(on_path(Path::new("/h/.local/bin"), "/usr/bin:/h/.local/bin/"));
    assert!(!on_path(Path::new("/h/.local/bin"), "/usr/bin::/h/.local/binx"));
    let export = r#"export PATH="$HOME/.local/bin:$PATH""#;
    assert_eq!(
        rc_for(home, "/bin/zsh", None, true),
        (home.join(".zshrc"), export.into())
    );
    assert_eq!(
        rc_for(home, "/usr/bin/zsh", Some("/h/.config/zsh"), false).0,
        Path::new("/h/.config/zsh/.zshrc")
    );
    assert_eq!(rc_for(home, "/bin/bash", None, false).0, home.join(".bashrc"));
    assert_eq!(rc_for(home, "/bin/bash", None, true).0, home.join(".bash_profile"));
    assert_eq!(
        rc_for(home, "/usr/bin/fish", None, false),
        (
            home.join(".config/fish/conf.d/gasho-daemon.fish"),
            r#"fish_add_path "$HOME/.local/bin""#.into()
        )
    );
    assert_eq!(rc_for(home, "", None, false).0, home.join(".profile"));

    let dir = tempfile::tempdir().unwrap();
    let rc = dir.path().join(".bashrc");
    std::fs::write(&rc, "alias ll='ls -l'").unwrap();
    assert!(add_line(&rc, export).unwrap());
    assert!(!add_line(&rc, export).unwrap());
    assert_eq!(
        std::fs::read_to_string(&rc).unwrap(),
        format!("alias ll='ls -l'\n\n{RC_MARK}\n{export}\n")
    );
    // A file that is not there yet (fish's conf.d).
    let fish = dir.path().join("conf.d/gasho-daemon.fish");
    assert!(add_line(&fish, "fish_add_path x").unwrap());
    assert_eq!(
        std::fs::read_to_string(&fish).unwrap(),
        format!("\n{RC_MARK}\nfish_add_path x\n")
    );
}

#[test]
fn on_macos_the_line_goes_to_the_file_a_login_bash_reads() {
    let home_with = |files: &[&str]| {
        let home = tempfile::tempdir().unwrap();
        for name in files {
            std::fs::write(home.path().join(name), "export FOO=1\n").unwrap();
        }
        home
    };
    // ~/.profile alone: a new ~/.bash_profile would keep bash from reading it.
    let home = home_with(&[".profile"]);
    let (rc, line) = rc_for(home.path(), "/bin/bash", None, true);
    assert_eq!(rc, home.path().join(".profile"));
    assert!(add_line(&rc, &line).unwrap());
    assert_eq!(listing(home.path()), vec![".profile"]);
    assert_eq!(
        std::fs::read_to_string(&rc).unwrap(),
        format!("export FOO=1\n\n{RC_MARK}\n{line}\n")
    );
    // The line stays the only one when a file that bash reads first is made after it.
    std::fs::write(home.path().join(".bash_profile"), ". ~/.profile\n").unwrap();
    let (rc, line) = rc_for(home.path(), "/bin/bash", None, true);
    assert_eq!(rc, home.path().join(".profile"));
    assert!(!add_line(&rc, &line).unwrap());

    for (there, read) in [
        (&[".bash_login", ".profile"][..], ".bash_login"),
        (&[".bash_profile", ".profile"], ".bash_profile"),
        (&[".bash_profile", ".bash_login", ".profile"], ".bash_profile"),
        (&[], ".bash_profile"),
    ] {
        let home = home_with(there);
        assert_eq!(
            rc_for(home.path(), "/bin/bash", None, true).0,
            home.path().join(read),
            "{there:?}"
        );
    }
    // Elsewhere what is in the home does not matter.
    let home = home_with(&[".profile"]);
    for (shell, macos, file) in [("/bin/bash", false, ".bashrc"), ("/bin/zsh", true, ".zshrc")] {
        assert_eq!(rc_for(home.path(), shell, None, macos).0, home.path().join(file));
    }
}

#[test]
fn the_service_s_file_is_written_when_it_changes_and_the_one_before_kept() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("systemd/user/gasho-daemon.service");
    assert!(write_service_file(&file, "one").unwrap());
    assert!(!Path::new(&format!("{}.bak", file.display())).exists());
    assert!(!write_service_file(&file, "one").unwrap());
    assert!(write_service_file(&file, "two").unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");
    assert_eq!(
        std::fs::read_to_string(format!("{}.bak", file.display())).unwrap(),
        "one"
    );
}

// 4rtofl/Gasho.Epic#1626
#[test]
fn a_service_s_file_that_cannot_be_written_whole_stays_as_it_was() {
    const DIR: &str = "GASHO_TEST_SERVICE_FILE_DIR";
    if let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) {
        // More than the block there is room for, which is enough for the .bak of the one before.
        write_service_file(&dir.join("gasho-daemon.service"), &"x".repeat(8192)).unwrap_err();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("gasho-daemon.service");
    std::fs::write(&file, "before\n").unwrap();
    let out = crate::util::test_again_with_little_room(
        module_path!(),
        "a_service_s_file_that_cannot_be_written_whole_stays_as_it_was",
        1,
        false,
        (DIR, dir.path()),
    );
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n");
    assert_eq!(
        listing(dir.path()),
        vec!["gasho-daemon.service", "gasho-daemon.service.bak"]
    );
}

#[test]
fn the_copy_is_put_in_place_before_the_agent_that_starts_it_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(&dir.path().join("daemon"));
    std::fs::create_dir_all(&l.root).unwrap();
    let program = dir.path().join("unpacked/gasho-daemon");
    write_exec(&program, "#!/bin/sh\necho 1.0.0\n");
    let home = dir.path().to_string_lossy().into_owned();
    let plist = |argv: &[String]| {
        setup::launchd_plist(&setup::ServiceInput {
            argv,
            cwd: &home,
            path: "/usr/bin:/bin",
            home: &home,
        })
    };
    // The agent of the form before starts current through /bin/sh: no copy.
    place_copy_for(&l, &plist(&crate::install::managed_argv("/n/node", &l)), &program).unwrap();
    assert!(!l.service_copy.exists());
    // launchd cannot start a copy that is not there.
    place_copy_for(&l, &plist(&crate::install::copy_argv(&l)), &program).unwrap();
    assert_eq!(
        std::fs::read(&l.service_copy).unwrap(),
        std::fs::read(&program).unwrap()
    );
    // Where it cannot be put, it says so, before the agent is written.
    let nowhere = layout_in(&dir.path().join("not-there"));
    let error = place_copy_for(&nowhere, &plist(&crate::install::copy_argv(&nowhere)), &program).unwrap_err();
    assert!(
        error.contains(&nowhere.service_copy.to_string_lossy().into_owned()),
        "{error}"
    );
}

#[test]
fn what_is_installed_decides_how_it_is_taken_over() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(&dir.path().join("daemon"));
    assert_eq!(found(&l, "1.0.0"), Found::Nothing);
    typescript(&l, "0.41.0");
    switch_to(&l, "0.41.0").unwrap();
    assert_eq!(found(&l, "1.0.0"), Found::Other("0.41.0".into()));
    unpacked(&version_dir(&l, "1.0.0"), "1.0.0");
    switch_to(&l, "1.0.0").unwrap();
    assert_eq!(found(&l, "1.0.0"), Found::This);
    assert_eq!(found(&l, "1.1.0"), Found::Other("1.0.0".into()));
    // `current` to a version no longer there: as if nothing were installed.
    switch_to(&l, "0.40.0").unwrap();
    assert_eq!(found(&l, "1.0.0"), Found::Nothing);
}

#[test]
fn a_trial_is_seen_to_end_confirmed_or_gone_back_by_the_files_the_versions_write() {
    let dir = tempfile::tempdir().unwrap();
    let l = layout_in(&dir.path().join("daemon"));
    typescript(&l, "0.41.0");
    unpacked(&version_dir(&l, "1.0.0"), "1.0.0");
    switch_to(&l, "0.41.0").unwrap();
    let since = 1_000;

    begin_trial(&l, "0.41.0", "1.0.0", since).unwrap();
    assert_eq!(current_version(&l).as_deref(), Some("1.0.0"));
    assert_eq!(trial_end(&l, "0.41.0", "1.0.0", since), None);
    // Counted by its first start: still on trial.
    std::fs::write(&l.trial_file, r#"{"from":"0.41.0","to":"1.0.0","at":1000,"starts":1}"#).unwrap();
    assert_eq!(trial_end(&l, "0.41.0", "1.0.0", since), None);

    // Confirmed: the version removes its trial.
    std::fs::remove_file(&l.trial_file).unwrap();
    assert_eq!(trial_end(&l, "0.41.0", "1.0.0", since), Some(TrialEnd::Confirmed));

    // Gone back by itself (start_on_trial): `current` to the version before, and why.
    begin_trial(&l, "0.41.0", "1.0.0", since).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    std::fs::write(&l.trial_file, r#"{"from":"0.41.0","to":"1.0.0","at":1000,"starts":1}"#).unwrap();
    assert_eq!(
        crate::self_update::start_on_trial(&l, "1.0.0", &|_| {}, 2_000).as_deref(),
        Some("0.41.0")
    );
    assert_eq!(
        trial_end(&l, "0.41.0", "1.0.0", since),
        Some(TrialEnd::RolledBack {
            error: Some("起動したあと、確かめが済む前に止まりました。".into())
        })
    );
    // One that went back before this switch does not count.
    assert_eq!(trial_end(&l, "0.41.0", "1.0.0", 3_000), None);
    assert_eq!(
        rt.block_on(wait_for_trial(&l, "0.41.0", "1.0.0", 3_000, Duration::from_millis(10))),
        None
    );
    assert_eq!(trial_wait(60_000), Duration::from_secs(180));
}

#[test]
fn the_service_managers_commands_run_in_turn_and_one_that_fails_stops_them_with_why() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("ran");
    let step = |script: &str, may_fail: bool| setup::ServiceStep {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            script.into(),
            "sh".into(),
            out.to_string_lossy().into_owned(),
        ],
        may_fail,
    };
    run_steps(
        &[
            step("echo one >> \"$1\"; exit 3", true),
            step("echo two >> \"$1\"", false),
        ],
        None,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "one\ntwo\n");
    // A step that fails and may not stops them, with which and why.
    let error = run_steps(&[step("exit 1", false), step("echo three >> \"$1\"", false)], None).unwrap_err();
    assert!(error.starts_with("/bin/sh -c exit 1 sh "), "{error}");
    assert!(error.contains("exit status: 1"), "{error}");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "one\ntwo\n");
}

// 4rtofl/Gasho.Epic#1626: the record was written after `current` was switched, and what failed there undid nothing.
#[test]
fn a_take_over_that_fails_leaves_the_version_before_its_records_and_its_service_s_file() {
    const RECORD: &str = "{\"from\":\"0.40.0\",\"to\":\"0.41.0\",\"at\":1}\n";
    for what in ["the record", "the switch", "the start"] {
        let dir = tempfile::tempdir().unwrap();
        let l = layout_in(&dir.path().join("daemon"));
        typescript(&l, "0.41.0");
        unpacked(&version_dir(&l, "1.0.0"), "1.0.0");
        switch_to(&l, "0.41.0").unwrap();
        let file = dir.path().join("gasho-daemon.service");
        std::fs::write(&file, "before\n").unwrap();
        if what == "the record" {
            // A folder at its place.
            std::fs::create_dir_all(l.update_file.join("x")).unwrap();
        } else {
            std::fs::write(&l.update_file, RECORD).unwrap();
        }
        if what == "the switch" {
            // A folder where switch_to makes the link aside.
            std::fs::create_dir_all(l.root.join(format!("current.{}/x", std::process::id()))).unwrap();
        }
        let started = std::cell::RefCell::new(Vec::new());
        let activate = |f: &Path| -> Result<(), String> {
            started.borrow_mut().push(std::fs::read_to_string(f).unwrap());
            Err("refused".into())
        };
        let error = take_over(&l, &file, "now\n", "0.41.0", "1.0.0", 1_000, &activate).unwrap_err();
        assert!(error.contains("so gasho-daemon 0.41.0 stays: "), "{what}: {error}");
        assert_eq!(current_version(&l).as_deref(), Some("0.41.0"), "{what}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n", "{what}");
        assert!(!l.trial_file.exists(), "{what}");
        if what != "the record" {
            assert_eq!(std::fs::read_to_string(&l.update_file).unwrap(), RECORD, "{what}");
        }
        // The service manager is asked only once all is written, and then given the file before again.
        let asked: &[&str] = if what == "the start" {
            &["now\n", "before\n"]
        } else {
            &[]
        };
        assert_eq!(*started.borrow(), asked, "{what}");
    }
}

/// A stand-in for launchctl (self-update.test.ts): the agent it has loaded is the file `loaded` beside it (a copy of the
/// plist bootstrapped; none when it is not there). `bootout-fails`: bootout fails and the agent stays; `refuse`:
/// bootstrap fails for a plist with the text in it.
const FAKE_LAUNCHCTL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$1" in
  print) [ -f "$dir/loaded" ] ;;
  bootout) [ -f "$dir/bootout-fails" ] && exit 5; rm -f "$dir/loaded" ;;
  bootstrap)
    if [ -f "$dir/loaded" ] || { [ -f "$dir/refuse" ] && grep -qF -- "$(cat "$dir/refuse")" "$3"; }; then
      echo "Bootstrap failed: 5: Input/output error" >&2
      exit 5
    fi
    cp "$3" "$dir/loaded" ;;
esac
"#;

#[test]
fn when_launchd_cannot_load_the_agent_of_the_version_taken_over_to_all_goes_back_and_launchd_loads_the_one_before() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    write_exec(&bin.join("launchctl"), FAKE_LAUNCHCTL);
    write_exec(&bin.join("sleep"), "#!/bin/sh\n");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let activate = |file: &Path| {
        run_steps(
            &setup::activate_commands_on("macos", &file.to_string_lossy(), 501),
            Some(std::ffi::OsStr::new(&path)),
        )
    };
    let l = layout_in(&dir.path().join("daemon"));
    let home = dir.path().to_string_lossy().into_owned();
    let file = dir.path().join("local.gasho.daemon.plist");
    let plist = |argv: &[String]| {
        setup::launchd_plist(&setup::ServiceInput {
            argv,
            cwd: &home,
            path: "/usr/bin:/bin",
            home: &home,
        })
    };
    // The TypeScript gasho-daemon's agent before (Node.js on its lib/cli.js), and the one `gasho-daemon install` writes.
    let before = plist(&["/n/node".into(), cli_in(&l.current).to_string_lossy().into_owned()]);
    let now = plist(&crate::install::managed_argv("/n/node", &l));
    let loaded = bin.join("loaded");

    // The TypeScript one installed and run by launchd, then taken over by 1.0.0.
    let take = |fake: Option<(&str, &str)>| {
        let _ = std::fs::remove_dir_all(&l.root);
        for f in ["refuse", "bootout-fails"] {
            let _ = std::fs::remove_file(bin.join(f));
        }
        typescript(&l, "0.41.0");
        unpacked(&version_dir(&l, "1.0.0"), "1.0.0");
        switch_to(&l, "0.41.0").unwrap();
        std::fs::write(&file, &before).unwrap();
        std::fs::write(&loaded, &before).unwrap();
        if let Some((name, text)) = fake {
            std::fs::write(bin.join(name), text).unwrap();
        }
        take_over(&l, &file, &now, "0.41.0", "1.0.0", 1_000, &activate)
    };
    let read = |f: &Path| std::fs::read_to_string(f).ok();

    take(None).unwrap();
    assert_eq!(read(&file), Some(now.clone()));
    assert_eq!(read(&loaded), Some(now.clone()));
    assert_eq!(current_version(&l).as_deref(), Some("1.0.0"));
    assert!(l.trial_file.exists() && l.update_file.exists());

    // bootstrap fails for the agent of 1.0.0, after bootout: its file goes back, and launchd loads that (gasho-daemon
    // is not left stopped), with the version before.
    let error = take(Some(("refuse", "<string>/bin/sh</string>"))).unwrap_err();
    assert!(
        error.starts_with("could not restart the service, so gasho-daemon 0.41.0 stays: "),
        "{error}"
    );
    assert_eq!(read(&file), Some(before.clone()));
    assert_eq!(read(&loaded), Some(before.clone()));
    assert_eq!(
        read(&dir.path().join("local.gasho.daemon.plist.bak")),
        Some(before.clone())
    );
    assert_eq!(current_version(&l).as_deref(), Some("0.41.0"));
    assert!(!l.trial_file.exists() && !l.update_file.exists());

    // bootout fails quietly and the agent before stays loaded: its file goes back to it too, with the version before,
    // so that neither runs against the other's file.
    take(Some(("bootout-fails", "1"))).unwrap_err();
    assert_eq!(read(&file), Some(before.clone()));
    assert_eq!(read(&loaded), Some(before));
    assert_eq!(current_version(&l).as_deref(), Some("0.41.0"));
    assert!(!l.trial_file.exists() && !l.update_file.exists());
}
