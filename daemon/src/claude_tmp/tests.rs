// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// claude-tmp.test.ts (4rtofl/Gasho.Legacy 91a86d8).
use std::time::SystemTime;

use super::*;

const UID: u32 = 1000;
const A: &str = "0b4d15fc-2468-4535-a574-5db3ba695366";
const B: &str = "8b2865d0-3f0c-4a4c-9e0c-14092681530e";
const C: &str = "e2f97bb2-a44c-41b3-a9a6-24b4ade72272";
const HOUR: i64 = 3_600_000;
/// 2026-11-18T12:00:00Z.
const NOW: i64 = 1_795_521_600_000;
const MAX_AGE: i64 = 72 * HOUR;

fn nobody(_: &str) -> bool {
    false
}

struct Tmp {
    _dir: tempfile::TempDir,
    dir: PathBuf,
    root: PathBuf,
    project: PathBuf,
}

fn tmp() -> Tmp {
    let d = tempfile::Builder::new().prefix("gasho-claude-tmp-").tempdir().unwrap();
    let dir = std::fs::canonicalize(d.path()).unwrap();
    let root = dir.join("root");
    let project = root.join(format!("claude-{UID}")).join("-home-rg-repo");
    std::fs::create_dir_all(&project).unwrap();
    Tmp {
        _dir: d,
        dir,
        root,
        project,
    }
}

fn set_time(file: &Path, at: i64) {
    let t = SystemTime::UNIX_EPOCH + Duration::from_millis(at as u64);
    std::fs::File::open(file).unwrap().set_modified(t).unwrap();
}

/// Sets the time of a folder and all that is in it.
fn age(dir: &Path, at: i64) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            age(&entry.path(), at);
        } else {
            set_time(&entry.path(), at);
        }
    }
    set_time(dir, at);
}

/// A session's folder as Claude Code leaves it, last changed at `at`.
fn session(project: &Path, id: &str, at: i64) -> PathBuf {
    let dir = project.join(id);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    std::fs::create_dir(dir.join("tasks")).unwrap();
    std::fs::write(dir.join("scratchpad").join("note.txt"), "x").unwrap();
    age(&dir, at);
    dir
}

fn exists(f: &Path) -> bool {
    std::fs::symlink_metadata(f).is_ok()
}

fn sweep(root: &Path, keep: impl Fn(&str) -> bool, now: i64) -> SweepResult {
    sweep_claude_tmp(root, keep, now, CLAUDE_TMP_MAX_AGE, UID)
}

#[test]
fn the_folder_is_in_the_one_chosen_with_an_absolute_path_or_in_gashos_in_the_cache_folder() {
    let own = claude_tmp_root(Path::new("/state"), None, None);
    let own = own.file_name().unwrap().to_str().unwrap();
    // As the TypeScript gasho-daemon names it: the first 12 hex digits of SHA-256 of the state folder.
    assert_eq!(own, "7ac1387d11b1");
    let root = |chosen: Option<&str>, cache: Option<&str>| claude_tmp_root(Path::new("/state"), chosen, cache);
    assert_eq!(root(Some("/data/tmp/"), Some("/c")), Path::new("/data/tmp").join(own));
    assert_eq!(root(None, Some("/c")), Path::new("/c/gasho/claude-tmp").join(own));
    assert_eq!(
        root(Some("relative/tmp"), Some("/c")),
        Path::new("/c/gasho/claude-tmp").join(own)
    );
    assert_eq!(root(Some(""), Some("/c")), Path::new("/c/gasho/claude-tmp").join(own));
    assert_eq!(root(None, None), home_dir().join(".cache/gasho/claude-tmp").join(own));
    // A daemon with another state folder has another folder; the same folder, the same one.
    assert_ne!(
        claude_tmp_root(Path::new("/state/one"), None, None),
        claude_tmp_root(Path::new("/state/two"), None, None)
    );
    assert_eq!(
        claude_tmp_root(Path::new("/state/one/"), None, None),
        claude_tmp_root(Path::new("/state/one"), None, None)
    );
}

#[test]
fn a_daemon_with_another_state_folder_leaves_the_first_ones_sessions_alone() {
    let t = tmp();
    let first = claude_tmp_root(Path::new("/state/one"), Some(t.root.to_str().unwrap()), None);
    let second = claude_tmp_root(Path::new("/state/two"), Some(t.root.to_str().unwrap()), None);
    let running = session(
        &first.join(format!("claude-{UID}")).join("-home-rg-app"),
        A,
        NOW - 100 * HOUR,
    );
    let left = session(
        &second.join(format!("claude-{UID}")).join("-home-rg-app"),
        B,
        NOW - 100 * HOUR,
    );
    assert_eq!(sweep(&second, nobody, NOW).removed, [left]);
    assert!(exists(&running));
}

#[test]
fn a_folder_is_ready_when_claude_code_can_make_its_own_in_it_and_leaves_nothing_of_the_try_behind() {
    use std::os::unix::fs::DirBuilderExt;
    let t = tmp();
    let own = |root: &Path| root.join(format!("claude-{UID}"));
    let fresh = t.dir.join("a").join("fresh");
    prepare_claude_tmp(&fresh, UID).unwrap();
    assert_eq!(std::fs::read_dir(own(&fresh)).unwrap().count(), 0);
    let file = t.dir.join("file");
    std::fs::write(&file, "x").unwrap();
    assert!(prepare_claude_tmp(&file.join("below"), UID).is_err());
    if uid() == 0 {
        eprintln!("skipped the read-only folders: root writes in them");
        return;
    }
    // Already there, so that making it succeeds: read-only itself, and with a read-only claude-<uid> in it.
    let read_only = t.dir.join("read-only");
    std::fs::DirBuilder::new().mode(0o555).create(&read_only).unwrap();
    assert!(prepare_claude_tmp(&read_only, UID).is_err());
    let inner = t.dir.join("inner");
    std::fs::create_dir(&inner).unwrap();
    std::fs::DirBuilder::new().mode(0o555).create(own(&inner)).unwrap();
    assert!(prepare_claude_tmp(&inner, UID).is_err());
}

#[test]
fn removing_a_session_removes_its_folder_in_every_working_folder_and_nothing_else() {
    let t = tmp();
    let other = t.root.join(format!("claude-{UID}")).join("-home-rg-other");
    let mine = session(&t.project, A, NOW);
    let moved = session(&other, A, NOW);
    let kept = session(&t.project, B, NOW);
    let mut removed = remove_session_tmp(&t.root, A, UID).unwrap();
    removed.sort();
    let mut expected = vec![mine.clone(), moved.clone()];
    expected.sort();
    assert_eq!(removed, expected);
    assert!(!exists(&mine) && !exists(&moved) && exists(&kept));
}

#[test]
fn only_a_sessions_id_is_looked_for_a_path_in_its_place_finds_nothing() {
    let t = tmp();
    session(&t.project, A, NOW);
    for id in ["..", "../..", &format!("../{A}"), "", "*", &A.to_uppercase()] {
        assert!(session_tmp_dirs(&t.root, id, UID).is_empty(), "{id}");
    }
    assert!(exists(&t.project.join(A)));
}

#[test]
fn a_symbolic_link_is_not_followed_at_any_level() {
    use std::os::unix::fs::symlink;
    let t = tmp();
    let outside = t.dir.join("outside");
    let precious = session(&outside, A, NOW);
    // In place of the session's folder, of the working folder, and of claude-<uid>.
    symlink(&precious, t.project.join(A)).unwrap();
    assert!(remove_session_tmp(&t.root, A, UID).unwrap().is_empty());
    std::fs::remove_file(t.project.join(A)).unwrap();
    symlink(&outside, t.root.join(format!("claude-{UID}")).join("-link")).unwrap();
    assert!(remove_session_tmp(&t.root, A, UID).unwrap().is_empty());
    let other = t.dir.join("other-root");
    std::fs::create_dir(&other).unwrap();
    symlink(&outside, other.join(format!("claude-{UID}"))).unwrap();
    assert!(remove_session_tmp(&other, A, UID).unwrap().is_empty());
    assert!(sweep(&other, nobody, NOW + 365 * 24 * HOUR).removed.is_empty());
    assert!(exists(&precious.join("scratchpad").join("note.txt")));
}

#[test]
fn a_link_inside_a_sessions_folder_is_removed_and_what_it_points_to_stays() {
    let t = tmp();
    let outside = t.dir.join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let mine = session(&t.project, A, NOW);
    std::os::unix::fs::symlink(&outside, mine.join("scratchpad").join("link")).unwrap();
    remove_session_tmp(&t.root, A, UID).unwrap();
    assert!(!exists(&mine));
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
}

#[test]
fn the_clean_up_removes_what_has_not_changed_for_72_hours_and_keeps_what_has() {
    let t = tmp();
    let old = session(&t.project, A, NOW - MAX_AGE - HOUR);
    let recent = session(&t.project, B, NOW - MAX_AGE + HOUR);
    // Old itself, but with one file written lately, deep inside.
    let touched = session(&t.project, C, NOW - MAX_AGE - HOUR);
    set_time(&touched.join("scratchpad").join("note.txt"), NOW - HOUR);
    let r = sweep(&t.root, nobody, NOW);
    assert_eq!(r.removed, [old]);
    assert!(r.failed.is_empty());
    assert!(exists(&recent) && exists(&touched));
}

#[test]
fn the_empty_folder_claude_code_makes_at_each_start_goes_after_72_hours_too() {
    let t = tmp();
    let dir = t.project.join(B);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    age(&dir, NOW - MAX_AGE + HOUR);
    assert!(sweep(&t.root, nobody, NOW).removed.is_empty());
    age(&dir, NOW - MAX_AGE - HOUR);
    assert_eq!(sweep(&t.root, nobody, NOW).removed, [dir]);
}

#[test]
fn the_clean_up_keeps_the_folder_of_a_session_in_use_however_old() {
    let t = tmp();
    let running = session(&t.project, A, NOW - 30 * 24 * HOUR);
    assert!(sweep(&t.root, |id| id == A, NOW).removed.is_empty());
    assert!(exists(&running));
}

#[test]
fn a_session_opened_again_while_its_folder_is_being_read_is_kept() {
    let t = tmp();
    let dir = session(&t.project, A, NOW - 30 * 24 * HOUR);
    let asked = std::cell::Cell::new(0);
    let r = sweep(
        &t.root,
        |_| {
            asked.set(asked.get() + 1);
            asked.get() > 1
        },
        NOW,
    );
    assert!(r.removed.is_empty());
    assert_eq!(asked.get(), 2);
    assert!(exists(&dir));
}

#[test]
fn the_clean_up_touches_only_sessions_folders_in_claude_uid_of_the_folder_it_is_given() {
    let t = tmp();
    let long = NOW + 365 * 24 * HOUR;
    // Another user's, one beside claude-<uid>, one with another name, a file, and a folder outside.
    let others = [
        session(&t.root.join("claude-1001").join("-home-x"), A, NOW),
        session(&t.root.join("not-claude"), A, NOW),
        session(&t.dir.join("outside"), A, NOW),
    ];
    let named = t.project.join("not-a-session");
    std::fs::create_dir(&named).unwrap();
    let file = t.project.join(C);
    std::fs::write(&file, "x").unwrap();
    assert!(sweep(&t.root, nobody, long).removed.is_empty());
    for f in others.iter().chain([&named, &file]) {
        assert!(exists(f), "{}", f.display());
    }
}

#[test]
fn a_folder_that_does_not_exist_yet_is_nothing_to_clean_up() {
    let t = tmp();
    assert_eq!(sweep(&t.dir.join("none"), nobody, NOW), SweepResult::default());
    assert!(remove_session_tmp(&t.dir.join("none"), A, UID).unwrap().is_empty());
}

#[test]
fn a_file_in_a_session_s_temporary_folder_names_that_session_other_paths_name_none() {
    assert_eq!(
        session_of_tmp_file(&format!("/c/claude-{UID}/-w/{A}/scratchpad/a.png"), UID),
        Some(A)
    );
    assert_eq!(session_of_tmp_file(&format!("/c/claude-{UID}/-w/{A}"), UID), None);
    assert_eq!(
        session_of_tmp_file(&format!("/c/claude-{UID}/-w/not-a-session/a.png"), UID),
        None
    );
    assert_eq!(session_of_tmp_file(&format!("/c/claude-1/-w/{A}/a.png"), UID), None);
    assert_eq!(session_of_tmp_file(&format!("/home/rg/{A}/a.png"), UID), None);
}

// ---- the folders of Claude Code 2.1.34x and later: claude-<uid>/s/<12 digits>/, one for each process ----

const P1: &str = "123456789012";
const P2: &str = "607163714066";
const P3: &str = "000000000001";
const MINUTE: i64 = 60_000;

/// A process's folder (`s/<name>`) as Claude Code leaves it, last changed at `at`.
fn process(root: &Path, name: &str, at: i64) -> PathBuf {
    let dir = root.join(format!("claude-{UID}")).join("s").join(name);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    std::fs::write(dir.join("scratchpad").join("note.txt"), "x").unwrap();
    age(&dir, at);
    dir
}

#[test]
fn a_process_s_folder_is_named_with_exactly_12_digits() {
    assert!(is_process_tmp_name(P1));
    for name in [
        "",
        "12345678901",
        "1234567890123",
        "12345678901a",
        "１２３４５６７８９０１２",
        A,
        "foo",
        "../12345678",
    ] {
        assert!(!is_process_tmp_name(name), "{name}");
    }
}

#[test]
fn the_clean_up_removes_a_process_s_folder_that_has_not_changed_for_72_hours_and_keeps_what_has() {
    let t = tmp();
    let old = process(&t.root, P1, NOW - MAX_AGE - HOUR);
    let recent = process(&t.root, P2, NOW - MAX_AGE + HOUR);
    // Old itself, but with one file written lately, deep inside.
    let touched = process(&t.root, P3, NOW - MAX_AGE - HOUR);
    set_time(&touched.join("scratchpad").join("note.txt"), NOW - HOUR);
    // The sessions' folders of the earlier layout are cleaned up as before, beside them.
    let session_old = session(&t.project, A, NOW - MAX_AGE - HOUR);
    let r = sweep(&t.root, nobody, NOW);
    let mut removed = r.removed.clone();
    removed.sort();
    let mut expected = vec![old, session_old];
    expected.sort();
    assert_eq!(removed, expected);
    assert!(r.failed.is_empty());
    // The two note.txt of one byte each.
    assert_eq!(r.removed_bytes, 2);
    assert!(exists(&recent) && exists(&touched));
    // claude-<uid>/s itself stays, for the Claude Codes that start next.
    assert!(exists(&t.root.join(format!("claude-{UID}")).join("s")));
}

#[test]
fn the_clean_up_asks_about_a_process_s_folder_as_s_and_its_name_and_keeps_it_however_old() {
    let t = tmp();
    let kept = process(&t.root, P1, NOW - 30 * 24 * HOUR);
    let gone = process(&t.root, P2, NOW - 30 * 24 * HOUR);
    let asked = std::cell::RefCell::new(Vec::new());
    let r = sweep(
        &t.root,
        |name| {
            asked.borrow_mut().push(name.to_string());
            name == format!("s/{P1}")
        },
        NOW,
    );
    assert_eq!(r.removed, [gone]);
    assert!(exists(&kept.join("scratchpad").join("note.txt")));
    let mut asked = asked.into_inner();
    asked.sort();
    asked.dedup();
    assert_eq!(asked, [format!("s/{P1}"), format!("s/{P2}")]);
}

#[test]
fn only_folders_named_with_12_digits_in_s_are_removed_and_a_symbolic_link_is_not_followed() {
    use std::os::unix::fs::symlink;
    let t = tmp();
    let long = NOW + 365 * 24 * HOUR;
    let s = t.root.join(format!("claude-{UID}")).join("s");
    let mut others = Vec::new();
    for name in ["foo", A, "123", "1234567890123"] {
        others.push(process(&t.root, name, NOW));
    }
    // A link named as a process's folder, and the folder it points to.
    let outside = t.dir.join("outside");
    let precious = process(&outside, P1, NOW);
    symlink(&precious, s.join(P2)).unwrap();
    // A file named as one.
    std::fs::write(s.join(P3), "x").unwrap();
    // Another user's, and one outside claude-<uid>.
    others.push(process(&t.root.join("claude-1001"), P1, NOW));
    let beside = t.root.join("s").join(P1);
    std::fs::create_dir_all(&beside).unwrap();
    age(&beside, NOW);
    others.push(beside);
    let r = sweep(&t.root, nobody, long);
    assert!(r.removed.is_empty(), "{:?}", r.removed);
    for f in others.iter().chain([&s.join(P2), &s.join(P3)]) {
        assert!(exists(f), "{}", f.display());
    }
    assert!(exists(&precious.join("scratchpad").join("note.txt")));
}

#[test]
fn a_symbolic_link_in_place_of_s_is_not_followed() {
    use std::os::unix::fs::symlink;
    let t = tmp();
    let outside = t.dir.join("outside");
    let precious = process(&outside, P1, NOW);
    let s = t.root.join(format!("claude-{UID}")).join("s");
    symlink(precious.parent().unwrap(), &s).unwrap();
    assert!(sweep(&t.root, nobody, NOW + 365 * 24 * HOUR).removed.is_empty());
    assert!(exists(&precious.join("scratchpad").join("note.txt")));
}

#[test]
fn removing_a_session_leaves_the_processes_folders_alone() {
    let t = tmp();
    let dir = process(&t.root, P1, NOW - 30 * 24 * HOUR);
    // As if a folder of the earlier layout had a session's id in s.
    let named = process(&t.root, A, NOW - 30 * 24 * HOUR);
    assert!(remove_session_tmp(&t.root, A, UID).unwrap().is_empty());
    assert!(exists(&dir) && exists(&named));
}

#[test]
fn a_file_in_a_process_s_folder_names_s_and_its_name() {
    let file = format!("/c/claude-{UID}/s/{P1}/scratchpad/a.png");
    assert_eq!(session_of_tmp_file(&file, UID), Some(format!("s/{P1}").as_str()));
    assert_eq!(
        session_of_tmp_file(&format!("/c/claude-{UID}/s/{P1}/scratchpad"), UID),
        Some(format!("s/{P1}").as_str())
    );
    assert_eq!(session_of_tmp_file(&format!("/c/claude-{UID}/s/{P1}"), UID), None);
    assert_eq!(session_of_tmp_file(&format!("/c/claude-{UID}/s/123/a.png"), UID), None);
    assert_eq!(session_of_tmp_file(&format!("/c/claude-{UID}/s/foo/a.png"), UID), None);
    assert_eq!(session_of_tmp_file(&format!("/c/claude-1/s/{P1}/a.png"), UID), None);
    assert_eq!(session_of_tmp_file(&format!("/c/x/s/{P1}/a.png"), UID), None);
}

#[test]
fn a_process_s_folder_made_from_10_minutes_before_to_a_minute_after_a_claude_code_started_is_that_one_s() {
    let unread = |_: i64| -> bool { panic!("read only when the time it was made is unknown") };
    let start = NOW - 30 * 24 * HOUR;
    let near = |made: i64| made_near_a_start(Some(made), &[NOW, start], unread);
    // However old.
    assert!(near(start - 10 * MINUTE));
    assert!(near(start - 6 * 1000));
    assert!(near(start + MINUTE));
    assert!(near(NOW - 200));
    assert!(!near(start - 10 * MINUTE - 1));
    assert!(!near(start + MINUTE + 1));
    assert!(!near(NOW - HOUR));
    // No Claude Code runs.
    assert!(!made_near_a_start(Some(start), &[], unread));
}

#[test]
fn when_the_time_a_folder_was_made_cannot_be_read_what_changed_after_the_earliest_start_less_10_minutes_is_kept() {
    let asked = std::cell::Cell::new(None);
    // Last changed a day ago.
    let changed = |since: i64| {
        asked.set(Some(since));
        since <= NOW - 24 * HOUR
    };
    assert!(made_near_a_start(
        None,
        &[NOW - HOUR, NOW - 2 * 24 * HOUR, NOW],
        changed
    ));
    assert_eq!(asked.get(), Some(NOW - 2 * 24 * HOUR - 10 * MINUTE));
    assert!(!made_near_a_start(None, &[NOW - HOUR], changed));
    asked.set(None);
    assert!(!made_near_a_start(None, &[], changed));
    assert_eq!(asked.get(), None);
}

#[test]
fn a_folder_just_made_is_kept_for_a_claude_code_just_started_and_one_whose_start_is_unknown_keeps_all() {
    let t = tmp();
    // Made now: the time it was made is now, or, where that cannot be read, it changed now.
    let dir = t.root.join(format!("claude-{UID}")).join("s").join(P1);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    let real_now = crate::util::now_ms();
    assert!(made_for_running(&dir, &[Some(real_now)]));
    assert!(!made_for_running(&dir, &[]));
    let old = process(&t.root, P2, NOW - 30 * 24 * HOUR);
    assert!(made_for_running(&old, &[Some(real_now - 365 * 24 * HOUR), None]));
}
