// `gasho-daemon install`: putting a release in place, the links, the line for PATH and how a trial is seen to end, in a
// layout in a temporary folder. The service manager is not run.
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
    assert_eq!(parse_args(&[]), Ok(InstallArgs::default()));
    assert_eq!(
        parse_args(&args(&[
            "--server",
            "http://g:7740",
            "--code",
            "123456",
            "--name",
            "box"
        ])),
        Ok(InstallArgs {
            server: Some("http://g:7740".into()),
            code: Some("123456".into()),
            name: Some("box".into()),
        })
    );
    for bad in [
        &["--server", "http://g:7740"][..],
        &["--code", "1"],
        &["--name", "box"],
        &["--server", "--code", "1"],
        &["--code"],
        &["--version", "1.0.0"],
    ] {
        assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
    }
}

#[test]
fn a_release_is_copied_flat_into_its_folder_through_a_hidden_one_with_the_link_for_the_typescript_skills() {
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
