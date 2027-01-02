// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fs;

use gasho_log::{Level, Limits, Log, Options, Sweep};

#[cfg(unix)]
use crate::common::output;
use crate::common::{
    At, DAY, NOW, again, child, ended, lines, names, options, quiet, start, tempdir, text, texts, until,
};

#[test]
fn a_start_leaves_a_line_with_the_time_the_level_and_the_version() {
    let tmp = tempdir();
    let dir = tmp.path().join("state/logs");
    let log = Log::open(options(&dir, &At::new(NOW)));
    log.start("gasho-x 1.2.3 started (pid 1)");
    assert_eq!(
        text(&dir, "20270102-000.jsonl"),
        r#"{"at":"2027-01-02T03:04:05.678Z","level":"info","from":"start","text":"gasho-x 1.2.3 started (pid 1)"}
"#
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("20270102-000.jsonl")), 0o600);
    }
}

#[cfg(unix)]
#[test]
fn a_folder_of_its_own_is_narrowed_and_one_with_other_files_is_left() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir();
    for (name, other, want) in [("own", false, 0o700), ("shared", true, 0o755)] {
        let dir = tmp.path().join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("20270101-000.jsonl"), "").unwrap();
        if other {
            fs::write(dir.join("notes.txt"), "").unwrap();
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        Log::open(options(&dir, &At::new(NOW))).start("x");
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, want, "{name}");
    }
}

// Of a program that did not narrow it, or that was copied there.
#[cfg(unix)]
#[test]
fn a_segment_gone_on_with_is_kept_from_others_even_in_a_folder_that_is_not() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir();
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(tmp.path().join("notes.txt"), "").unwrap();
    let file = tmp.path().join("20270102-000.jsonl");
    fs::write(&file, "").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    Log::open(options(tmp.path(), &At::new(NOW))).write(Level::Info, "x", "one");
    assert_eq!(texts(tmp.path(), "20270102-000.jsonl"), ["one"]);
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_line_says_who_wrote_it_and_keeps_its_own_lines_in_one() {
    let tmp = tempdir();
    let log = Log::open(options(tmp.path(), &At::new(NOW)));
    log.write(Level::Error, "hub_client", "a\n\"b\"\tあ");
    log.write(Level::Debug, "hub_client", "not by default");
    let all = lines(tmp.path(), "20270102-000.jsonl");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].level, Level::Error);
    assert_eq!(all[0].from, "hub_client");
    assert_eq!(all[0].text, "a\n\"b\"\tあ");
    assert_eq!(text(tmp.path(), "20270102-000.jsonl").lines().count(), 1);
}

#[test]
fn a_restart_goes_on_in_the_segment_of_the_day_until_it_is_full() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    let full = || Options {
        limits: Limits {
            segment_bytes: 200,
            ..Limits::default()
        },
        ..options(tmp.path(), &clock)
    };
    for text in ["one", "two", "three", "four"] {
        Log::open(full()).write(Level::Info, "x", text);
    }
    // 73 bytes a line, or a little more: the third reaches 200.
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl", "20270102-001.jsonl"]);
    assert_eq!(texts(tmp.path(), "20270102-000.jsonl"), ["one", "two", "three"]);
    assert_eq!(texts(tmp.path(), "20270102-001.jsonl"), ["four"]);
}

#[test]
fn a_line_that_was_cut_short_does_not_join_the_next_one() {
    let tmp = tempdir();
    fs::write(tmp.path().join("20270102-000.jsonl"), r#"{"at":"2027-01-02T03"#).unwrap();
    Log::open(options(tmp.path(), &At::new(NOW))).write(Level::Info, "x", "whole");
    let held = text(tmp.path(), "20270102-000.jsonl");
    let held: Vec<&str> = held.lines().collect();
    assert_eq!(held.len(), 2);
    assert_eq!(held[0], r#"{"at":"2027-01-02T03"#);
    assert_eq!(gasho_log::Line::parse(held[1]).unwrap().text, "whole");
}

#[test]
fn a_clock_that_goes_back_does_not_switch_and_no_segment_is_dated_before_the_newest() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    let log = Log::open(options(tmp.path(), &clock));
    log.write(Level::Info, "x", "one");
    clock.add(-DAY);
    log.write(Level::Info, "x", "two");
    drop(log);
    Log::open(options(tmp.path(), &clock)).write(Level::Info, "x", "three");
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl"]);
    let all = lines(tmp.path(), "20270102-000.jsonl");
    // The line keeps the clock's time.
    assert_eq!(all[1].at, "2027-01-01T03:04:05.678Z");
    assert_eq!(all[2].text, "three");
}

#[test]
fn past_999_segments_in_a_day_the_number_grows() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    fs::write(tmp.path().join("20270102-998.jsonl.gz"), "").unwrap();
    let mut o = options(tmp.path(), &clock);
    o.limits.segment_bytes = 1;
    let log = Log::open(o);
    for text in ["one", "two", "three"] {
        log.write(Level::Info, "x", text);
    }
    assert_eq!(texts(tmp.path(), "20270102-999.jsonl"), ["one"]);
    assert_eq!(texts(tmp.path(), "20270102-1000.jsonl"), ["two"]);
    assert_eq!(texts(tmp.path(), "20270102-1001.jsonl"), ["three"]);
}

#[test]
fn lines_that_cannot_be_written_are_dropped_and_told_of_once_they_can_be() {
    let tmp = tempdir();
    let file = tmp.path().join("in the way");
    fs::write(&file, "x").unwrap();
    let dir = file.join("logs");
    let clock = At::new(NOW);
    let log = Log::open(options(&dir, &clock));
    log.write(Level::Info, "x", "one");
    log.write(Level::Info, "x", "two");
    assert_eq!(log.dropped(), 2);
    fs::remove_file(&file).unwrap();
    // It is tried again every 30 seconds.
    clock.add(29_000);
    log.write(Level::Info, "x", "three");
    assert_eq!(log.dropped(), 3);
    clock.add(1_000);
    log.write(Level::Info, "x", "four");
    assert_eq!(log.dropped(), 3);
    let all = lines(&dir, "20270102-000.jsonl");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].level, Level::Warn);
    assert!(all[0].text.starts_with("3 lines were not written ("), "{}", all[0].text);
    assert_eq!(all[1].text, "four");
}

#[cfg(unix)]
#[test]
fn a_folder_that_may_not_be_written_drops_the_lines() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir();
    let dir = tmp.path().join("logs");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    // Nothing is refused to root.
    if fs::write(dir.join("x"), "").is_ok() {
        return;
    }
    let log = Log::open(options(&dir, &At::new(NOW)));
    log.start("one");
    log.write(Level::Error, "x", "two");
    assert_eq!(log.dropped(), 2);
    assert!(log.sweep_now().is_err());
}

// As on a full disk: no file may grow past one block, and a write past it fails.
#[cfg(unix)]
#[test]
fn a_full_disk_drops_the_lines_and_the_log_goes_on_once_there_is_room() {
    const NAME: &str = "write::a_full_disk_drops_the_lines_and_the_log_goes_on_once_there_is_room";
    if let Some(dir) = child() {
        let clock = At::new(NOW);
        let log = Log::open(options(&dir, &clock));
        for i in 0..40 {
            log.write(Level::Info, "x", &format!("line {i} of a disk that is full"));
        }
        assert!(log.dropped() > 0);
        let dropped = log.dropped();
        // The next day's file has room.
        clock.add(DAY);
        log.write(Level::Info, "x", "after");
        assert_eq!(log.dropped(), dropped);
        assert!(texts(&dir, "20270103-000.jsonl")[0].starts_with(&format!("{dropped} lines were not written (")));
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let out = output(
        std::process::Command::new("sh")
            .args(["-c", r#"trap '' XFSZ; ulimit -f 1; exec "$0" "$@""#])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .envs(again(NAME, tmp.path()).get_envs().filter_map(|(k, v)| Some((k, v?)))),
    );
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // What was written before is whole, but for the line the limit cut.
    let first = text(tmp.path(), "20270102-000.jsonl");
    let mut whole: Vec<&str> = first.lines().collect();
    whole.pop();
    assert!(!whole.is_empty());
    for (i, l) in whole.iter().enumerate() {
        let l = gasho_log::Line::parse(l).unwrap();
        assert_eq!(l.text, format!("line {i} of a disk that is full"));
    }
    assert_eq!(texts(tmp.path(), "20270103-000.jsonl")[1], "after");
}

#[test]
fn a_folder_taken_away_is_made_again() {
    let tmp = tempdir();
    let dir = tmp.path().join("logs");
    let clock = At::new(NOW);
    let log = Log::open(options(&dir, &clock));
    log.write(Level::Info, "x", "one");
    // Renamed away, as Windows does not remove a file that is open.
    if fs::rename(&dir, tmp.path().join("gone")).is_err() {
        return;
    }
    clock.add(30_000);
    log.write(Level::Info, "x", "two");
    assert_eq!(texts(&dir, "20270102-000.jsonl"), ["two"]);
}

#[test]
fn a_token_does_not_reach_the_file_and_a_path_and_a_session_do() {
    const TOKEN: &str = "Q29udHJvbC1QbGFuZS1Ub2tlbl8xMjM0NTY3ODkwYWI";
    let tmp = tempdir();
    let mut o = options(tmp.path(), &At::new(NOW));
    o.limits.line_bytes = 300;
    let log = Log::open(o);
    log.redactor().add_secret("a secret that was told");
    let kept = "/home/rg/.config/gasho/accounts.json of session 0b5f7a52-1c1e-4f39-9a57-0e6a4c0a9d11";
    log.write(
        Level::Error,
        "x",
        &format!("could not send {TOKEN} for {kept}: a secret that was told"),
    );
    log.write(
        Level::Error,
        "x",
        &format!("wss://hub.example/ws?token={TOKEN}: refused; {{\"token\":\"{TOKEN}\"}}"),
    );
    // Across the place where a line is cut: hidden first, then cut.
    for pad in 250..310 {
        log.write(Level::Error, "x", &format!("{} {TOKEN}", "-".repeat(pad)));
    }
    let held = text(tmp.path(), "20270102-000.jsonl");
    for part in [TOKEN, &TOKEN[..12], "a secret that was told"] {
        assert!(!held.contains(part), "{part}");
    }
    assert!(held.contains(kept));
}

#[test]
fn a_long_line_is_cut_between_letters_and_says_how_much_is_gone() {
    let tmp = tempdir();
    let mut o = options(tmp.path(), &At::new(NOW));
    o.limits.line_bytes = 10;
    let log = Log::open(o);
    log.write(Level::Info, "x", "0123456789");
    log.write(Level::Info, "x", "ああああ");
    assert_eq!(
        texts(tmp.path(), "20270102-000.jsonl"),
        ["0123456789", "あああ…(+3 bytes)"]
    );
}

#[test]
fn two_processes_in_one_folder_lose_no_line_and_mix_none() {
    const LINES: usize = 1000;
    if let Some(dir) = child() {
        let who = std::env::var("GASHO_LOG_TEST_WHO").unwrap();
        // The system's clock, and the sweep in its thread.
        let mut o = Options::new(dir.join("logs"));
        o.limits.segment_bytes = 4096;
        // Both at once, from the first line on.
        fs::write(dir.join(format!("ready-{who}")), "").unwrap();
        until("the other one", || dir.join("go").exists().then_some(()));
        let log = Log::open(o);
        for i in 0..LINES {
            log.write(Level::Info, &who, &i.to_string());
        }
        assert_eq!(log.dropped(), 0);
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let whos = ["a", "b"];
    let running: Vec<_> = whos
        .iter()
        .map(|who| {
            start(
                again(
                    "write::two_processes_in_one_folder_lose_no_line_and_mix_none",
                    tmp.path(),
                )
                .env("GASHO_LOG_TEST_WHO", who)
                .stdout(std::process::Stdio::null()),
            )
        })
        .collect();
    until("both", || {
        whos.iter()
            .all(|who| tmp.path().join(format!("ready-{who}")).exists())
            .then_some(())
    });
    fs::write(tmp.path().join("go"), "").unwrap();
    assert!(ended(running).iter().all(|s| s.success()));
    let _quiet = quiet();
    let dir = tmp.path().join("logs");
    // What a process that ended left half done is put right.
    let mut o = Options::new(&dir);
    o.sweep = Sweep::Off;
    let log = Log::open(o);
    log.sweep_now().unwrap();
    drop(log);
    let mut all = Vec::new();
    let mut files = names(&dir);
    files.sort_by_key(|n| (n.len() - if n.ends_with(".gz") { 3 } else { 0 }, n.clone()));
    for name in &files {
        all.extend(lines(&dir, name));
    }
    assert!(files.len() > 2 * LINES * 60 / 4096, "{files:?}");
    for who in whos {
        // Each one's lines, in the order it wrote them.
        let of: Vec<usize> = all
            .iter()
            .filter(|l| l.from == who)
            .map(|l| l.text.parse().unwrap())
            .collect();
        assert_eq!(of, (0..LINES).collect::<Vec<_>>(), "{who}");
    }
}

/// Who may open the log on Windows, where a folder gives what is made in it to those whom it lets in itself.
#[cfg(windows)]
mod on_windows {
    use std::collections::BTreeSet;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::process::Command;

    use gasho_os::fs::{create_private_dir, link_dir, remove_link};

    use super::*;
    use crate::common::Dir;

    /// What a program of the system says. It has nothing of what this process has open, as it would on Unix (common::start).
    fn said(c: &mut Command) -> String {
        let out = c.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A folder that lets everybody open what is made in it.
    fn open_to_all() -> Dir {
        let tmp = tempdir();
        said(
            Command::new("icacls.exe")
                .arg(tmp.path())
                .args(["/grant", "*S-1-1-0:(OI)(CI)F"]),
        );
        tmp
    }

    /// Who may open what is at `path`, as the system has it written (SDDL).
    fn list_of(path: &Path) -> String {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("list");
        said(Command::new("icacls.exe").arg(path).arg("/save").arg(&file));
        let words: Vec<u16> = fs::read(&file)
            .unwrap()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        let text = String::from_utf16(&words).unwrap();
        let list = text.lines().find(|l| l.starts_with("D:"));
        list.unwrap_or_else(|| panic!("{}: {text}", path.display())).to_string()
    }

    fn lets_everybody_in(path: &Path) -> bool {
        list_of(path).contains(";;;WD)")
    }

    /// The SID of this user.
    fn me() -> String {
        let said = said(Command::new("whoami.exe").args(["/user", "/fo", "csv", "/nh"]));
        said.trim().rsplit('"').nth(1).unwrap().to_string()
    }

    const SYSTEM: &str = "S-1-5-18";

    /// The SID of who is `named` in a list: some have a name of their own there, as the system, and the administrator that
    /// Windows comes with.
    fn sid_of<'a>(named: &'a str, me: &'a str) -> &'a str {
        match named {
            "SY" => SYSTEM,
            "LS" => "S-1-5-19",
            "NS" => "S-1-5-20",
            "LA" if me.ends_with("-500") => me,
            _ => named,
        }
    }

    /// Who is let in by a list, by their SIDs.
    fn who_is_in<'a>(list: &'a str, me: &'a str) -> BTreeSet<&'a str> {
        let who = list.split('(').skip(1);
        who.map(|e| sid_of(e.trim_end_matches(')').split(';').nth(5).unwrap(), me))
            .collect()
    }

    /// That nobody but this user and the system may open what is at `path`, and that it does not go by the folder above.
    fn assert_alone(path: &Path) {
        let (list, me) = (list_of(path), me());
        // They are one when this runs as the system.
        let want = BTreeSet::from([me.as_str(), SYSTEM]);
        assert_eq!(who_is_in(&list, &me), want, "{}: {list}", path.display());
        assert!(list.starts_with("D:P"), "{}: {list}", path.display());
    }

    #[test]
    fn who_is_let_in_is_told_whatever_they_are_named_and_whoever_this_runs_as() {
        let (person, admin) = ("S-1-5-21-1-2-3-1001", "S-1-5-21-1-2-3-500");
        for (list, me, want) in [
            (
                "D:P(A;;FA;;;SY)(A;;FA;;;S-1-5-21-1-2-3-1001)",
                person,
                vec![SYSTEM, person],
            ),
            ("D:P(A;;FA;;;LA)(A;;FA;;;SY)", admin, vec![SYSTEM, admin]),
            // As a service.
            ("D:P(A;;FA;;;SY)(A;;FA;;;SY)", SYSTEM, vec![SYSTEM]),
            ("D:P(A;;FA;;;SY)(A;;FA;;;LS)", "S-1-5-19", vec![SYSTEM, "S-1-5-19"]),
            // Others.
            ("D:P(A;;FA;;;SY)(A;;FA;;;WD)", person, vec![SYSTEM, "WD"]),
            ("D:P(A;;FA;;;SY)(A;;FA;;;LA)", person, vec![SYSTEM, "LA"]),
        ] {
            assert_eq!(who_is_in(list, me), BTreeSet::from_iter(want), "{list}");
        }
    }

    /// The folder of the log and every file in it, how many that are.
    fn assert_all_alone(dir: &Path) -> usize {
        assert_alone(dir);
        let files: Vec<_> = fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).collect();
        for file in &files {
            assert_alone(file);
        }
        files.len()
    }

    // 完了の条件 7 of 4rtofl/Gasho.Daemon#638.
    #[test]
    fn a_folder_that_is_gone_is_made_again_for_this_user_alone() {
        // Right in the folder that lets everybody in; and with the one above it gone as well.
        for above in [None, Some("state")] {
            let tmp = open_to_all();
            let gone = tmp.path().join(above.unwrap_or("logs"));
            let dir = above.map_or_else(|| gone.clone(), |_| gone.join("logs"));
            let clock = At::new(NOW);
            let log = Log::open(options(&dir, &clock));
            for text in ["one", "two", "three"] {
                log.write(Level::Info, "x", text);
                assert_eq!(texts(&dir, "20270102-000.jsonl"), [text]);
                let beside = tmp.path().join(text);
                fs::create_dir(&beside).unwrap();
                assert!(lets_everybody_in(&beside));
                assert_alone(&gone);
                // With the gate of the numbers.
                assert_eq!(assert_all_alone(&dir), 2);
                fs::remove_dir_all(&gone).unwrap();
                // It looks every 30 seconds whether its file is still there.
                clock.add(30_000);
            }
            assert_eq!(log.dropped(), 0);
            log.write(Level::Info, "x", "four");
            clock.add(DAY);
            log.write(Level::Info, "x", "five");
            log.sweep_now().unwrap();
            assert_eq!(names(&dir), ["20270102-000.jsonl.gz", "20270103-000.jsonl"]);
            assert_eq!(assert_all_alone(&dir), 4);
        }
    }

    #[test]
    fn a_folder_that_was_put_there_meanwhile_is_written_to_only_if_it_is_this_users_alone() {
        let tmp = open_to_all();
        let dir = tmp.path().join("logs");
        let clock = At::new(NOW);
        let log = Log::open(options(&dir, &clock));
        log.write(Level::Info, "x", "one");
        fs::remove_dir_all(&dir).unwrap();

        fs::create_dir(&dir).unwrap();
        assert!(lets_everybody_in(&dir));
        clock.add(30_000);
        log.write(Level::Info, "x", "two");
        assert_eq!((fs::read_dir(&dir).unwrap().count(), log.dropped()), (0, 1));
        fs::remove_dir(&dir).unwrap();

        // A link, though to a folder that is.
        let elsewhere = tmp.path().join("elsewhere");
        create_private_dir(&elsewhere).unwrap();
        link_dir(&elsewhere, &dir).unwrap();
        clock.add(30_000);
        log.write(Level::Info, "x", "three");
        assert_eq!((fs::read_dir(&elsewhere).unwrap().count(), log.dropped()), (0, 2));
        remove_link(&dir).unwrap();

        create_private_dir(&dir).unwrap();
        clock.add(30_000);
        log.write(Level::Info, "x", "four");
        let held = texts(&dir, "20270102-000.jsonl");
        assert_eq!((held.len(), held[1].as_str(), log.dropped()), (2, "four", 2));
        assert!(
            held[0].starts_with("2 lines were not written (") && held[0].contains("folder"),
            "{held:?}"
        );
        assert_eq!(assert_all_alone(&dir), 2);
    }

    /// Writes to a folder, one that was there and one that the log makes; has it removed by `remove`, as a person or an
    /// uninstaller does; and writes on.
    fn goes_on_once_removed(remove: fn(&Path)) {
        for was_there in [false, true] {
            let tmp = open_to_all();
            let dir = tmp.path().join("logs");
            if was_there {
                fs::create_dir(&dir).unwrap();
            }
            let clock = At::new(NOW);
            let log = Log::open(options(&dir, &clock));
            log.write(Level::Info, "x", "one");
            clock.add(DAY);
            log.write(Level::Info, "x", "two");
            assert_eq!(log.sweep_now().unwrap().sealed, 1);
            for file in fs::read_dir(&dir).unwrap() {
                fs::remove_file(file.unwrap().path()).unwrap();
            }
            remove(&dir);
            // Its name is free before the log looks again. What gets it is not the one that was there.
            fs::create_dir(&dir).unwrap_or_else(|e| panic!("was there: {was_there}: {e}"));
            clock.add(30_000);
            log.write(Level::Info, "x", "lost");
            assert_eq!((fs::read_dir(&dir).unwrap().count(), log.dropped()), (0, 1));
            remove(&dir);
            clock.add(30_000);
            log.write(Level::Info, "x", "three");
            let held = texts(&dir, "20270103-000.jsonl");
            assert_eq!(
                (held.len(), held[1].as_str(), log.dropped()),
                (2, "three", 1),
                "{held:?}"
            );
            assert_eq!(assert_all_alone(&dir), 2);
            // And once more, now that the log has made it.
            for file in fs::read_dir(&dir).unwrap() {
                fs::remove_file(file.unwrap().path()).unwrap();
            }
            remove(&dir);
            clock.add(30_000);
            log.write(Level::Info, "x", "four");
            assert_eq!(texts(&dir, "20270103-000.jsonl"), ["four"]);
        }
    }

    #[test]
    fn a_folder_that_is_removed_leaves_its_name_at_once_and_is_made_again() {
        goes_on_once_removed(|dir| fs::remove_dir(dir).unwrap());
    }

    // As RemoveDirectoryW did it everywhere, and does where a file system knows no other way.
    #[test]
    fn a_folder_whose_name_is_free_only_once_all_have_closed_it_is_made_again_too() {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x1_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x200_0000;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x400_0000;
        goes_on_once_removed(|dir| {
            let opened = fs::File::options()
                .access_mode(DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_DELETE_ON_CLOSE)
                .open(dir);
            drop(opened.unwrap());
        });
    }

    #[test]
    fn a_folder_that_was_put_there_meanwhile_is_not_swept() {
        for linked in [false, true] {
            let tmp = open_to_all();
            let [dir, elsewhere] = ["logs", "elsewhere"].map(|name| tmp.path().join(name));
            let log = Log::open(options(&dir, &At::new(NOW)));
            log.write(Level::Info, "x", "one");
            fs::remove_dir_all(&dir).unwrap();

            let theirs = if linked { &elsewhere } else { &dir };
            fs::create_dir(theirs).unwrap();
            // One that a sweep removes for its age, one that it compresses, and what one left on the way.
            let held = [
                ("20261101-000.jsonl.gz", "old"),
                ("20270101-000.jsonl", "done\n"),
                ("20270101-001.jsonl.gz.0123456789abcdef.tmp", "left"),
            ];
            for (name, text) in held {
                fs::write(theirs.join(name), text).unwrap();
            }
            if linked {
                link_dir(theirs, &dir).unwrap();
            }
            let swept = log.sweep_now();
            let mut there: Vec<_> = fs::read_dir(theirs).unwrap().map(|f| f.unwrap().path()).collect();
            there.sort();
            assert_eq!(
                there,
                held.map(|(name, _)| theirs.join(name)),
                "linked: {linked}: {swept:?}"
            );
            for (name, text) in held {
                assert_eq!(fs::read_to_string(theirs.join(name)).unwrap(), text);
            }
            assert_eq!(swept.unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    }

    // Else who chose a folder for it that others may open would have no log any more.
    #[test]
    fn a_folder_that_was_there_at_the_start_is_written_to_whoever_may_open_it() {
        for linked in [false, true] {
            let tmp = open_to_all();
            let real = tmp.path().join("real");
            fs::create_dir(&real).unwrap();
            let dir = if linked { tmp.path().join("link") } else { real.clone() };
            if linked {
                link_dir(&real, &dir).unwrap();
            }
            let clock = At::new(NOW);
            let log = Log::open(options(&dir, &clock));
            log.write(Level::Info, "x", "one");
            assert!(lets_everybody_in(&real));
            assert_alone(&real.join("20270102-000.jsonl"));
            clock.add(DAY);
            log.write(Level::Info, "x", "two");
            assert_eq!(texts(&real, "20270103-000.jsonl"), ["two"]);
            assert_eq!(log.sweep_now().unwrap().sealed, 1);
            assert_eq!(names(&real), ["20270102-000.jsonl.gz", "20270103-000.jsonl"]);
            // Its files alone are gone.
            for file in fs::read_dir(&real).unwrap() {
                fs::remove_file(file.unwrap().path()).unwrap();
            }
            clock.add(30_000);
            log.write(Level::Info, "x", "three");
            assert_eq!(texts(&real, "20270103-000.jsonl"), ["three"]);
            assert_eq!(log.dropped(), 0, "linked: {linked}");
        }
    }
}
