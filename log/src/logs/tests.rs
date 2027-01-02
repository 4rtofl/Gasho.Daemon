// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::cell::Cell;
use std::fs::{self, File};
use std::time::{Duration, UNIX_EPOCH};

use flate2::write::GzEncoder;

use super::*;
use crate::step::tempdir;
use crate::time::{iso, parse_iso};
use crate::{Level, Line, Log, Options, Sweep};

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// 2027-01-02T03:04:05.678Z: in Japan, 12:04:05.678.
const NOW: i64 = 1_798_859_045_678;
/// The start of that day in Japan.
const MIDNIGHT: i64 = NOW - 43_445_678;

fn nine(_: i64) -> i64 {
    9 * HOUR
}

const JAPAN: Here = Here {
    now_ms: NOW,
    offset: &nine,
    held: 1000,
};

fn args(all: &[&str]) -> Vec<String> {
    all.iter().map(ToString::to_string).collect()
}

/// What the command prints, and what it says besides.
fn run(dir: Option<&Path>, here: &Here, given: &[&str]) -> (String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run(dir, &args(given), here, &mut out, &mut err).unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (text(out), text(err))
}

fn line(at: i64, level: Level, text: &str) -> String {
    let line = Line {
        at: iso(at),
        level,
        from: "hub".into(),
        text: text.into(),
    };
    line.to_json() + "\n"
}

/// Puts a segment there, compressed or not, as if it was last written at `at`.
fn put(dir: &Path, name: &str, held: &str, at: i64) {
    let path = dir.join(name);
    if name.ends_with(".gz") {
        let mut gz = GzEncoder::new(File::create(&path).unwrap(), flate2::Compression::default());
        gz.write_all(held.as_bytes()).unwrap();
        gz.finish().unwrap();
    } else {
        fs::write(&path, held).unwrap();
    }
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(at as u64))
        .unwrap();
}

#[test]
fn the_lines_are_printed_the_oldest_first_with_the_local_time_or_as_they_are_in_the_files() {
    let tmp = tempdir();
    let before = line(NOW - DAY, Level::Info, "起動");
    put(tmp.path(), "20270101-000.jsonl.gz", &before, NOW - DAY);
    // With what a later version adds.
    let today = line(NOW, Level::Warn, "文\u{202e}\nつづき").replace("\"}", "\",\"later\": [1]}");
    put(tmp.path(), "20270102-000.jsonl", &today, NOW);
    let want = "2027-01-01 12:04:05.678 info hub: 起動\n2027-01-02 12:04:05.678 warn hub: 文\u{fffd}\n    つづき\n";
    assert_eq!(run(Some(tmp.path()), &JAPAN, &[]), (want.into(), String::new()));
    assert!(today.contains("later") && today.contains('\u{202e}'));
    assert_eq!(
        run(Some(tmp.path()), &JAPAN, &["--json"]),
        (before + &today, String::new())
    );
}

// 完了の条件 3 of 4rtofl/Gasho.Daemon#638, as the command has it.
#[test]
fn the_lines_are_picked_by_time_level_words_and_number() {
    let tmp = tempdir();
    let held = [
        line(MIDNIGHT - 1, Level::Info, "a"),
        line(MIDNIGHT, Level::Warn, "b"),
        line(NOW, Level::Error, "Cannot c"),
        line(MIDNIGHT + DAY - 1, Level::Info, "d"),
        line(MIDNIGHT + DAY, Level::Debug, "e"),
    ];
    put(tmp.path(), "20270101-000.jsonl", &held.concat(), MIDNIGHT + DAY);
    for (given, want) in [
        (&[][..], "a b c d e"),
        (&["--since", "2027-01-02"], "b c d e"),
        (&["--until", "2027-01-02"], "a b c d"),
        (&["--since", "2027-01-02", "--until", "2027-01-02"], "b c d"),
        (&["--since", "12:04"], "c d e"),
        (&["--since", "12:04:06"], "d e"),
        (&["--until", "12:04:05.678"], "a b"),
        (&["--since", "2027-01-02 12:04:05.678"], "c d e"),
        (&["--since=2027-01-02T12:04"], "c d e"),
        // As the files have it.
        (&["--until", "2027-01-02T03:04:05.678Z"], "a b"),
        (&["--level", "warn"], "b c"),
        (&["--grep", "cannot"], "c"),
        (&["--grep=HUB"], "a b c d e"),
        (&["--limit", "2"], "d e"),
        (&["--limit", "1", "--level", "warn"], "c"),
        (&["--limit", "0"], "a b c d e"),
    ] {
        let (out, err) = run(Some(tmp.path()), &JAPAN, given);
        let texts: Vec<&str> = out.lines().map(|l| l.rsplit(' ').next().unwrap()).collect();
        assert_eq!(texts.join(" "), want, "{given:?}");
        assert_eq!(err, "");
    }
}

#[test]
fn a_local_time_is_found_on_both_sides_of_a_change_of_the_clocks() {
    let change = 1000 * HOUR;
    let east = |t: i64| if t < change { HOUR } else { 2 * HOUR };
    let west = |t: i64| if t < change { -5 * HOUR } else { -4 * HOUR };
    for zone in [&east as &dyn Fn(i64) -> i64, &west] {
        for t in [-30, -3, -1, 1, 3, 30].map(|half| change + half * HOUR / 2) {
            let hours = (t - change) as f64 / HOUR as f64;
            assert_eq!(times_of(t + zone(t), zone), [t], "{hours}");
        }
    }
}

/// Logs a line at each write, as a program that runs does.
struct Busy {
    log: Log,
    out: Vec<u8>,
    writes: Cell<usize>,
}

impl Write for Busy {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.log.write(Level::Info, "hub", "later");
        self.writes.set(self.writes.get() + 1);
        self.out.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn every_line_is_printed_once_however_many_they_are_and_whatever_is_written_meanwhile() {
    let tmp = tempdir();
    let mut want = Vec::new();
    for day in 1..=5 {
        let at = MIDNIGHT + day * DAY;
        let texts: Vec<String> = (0..37).map(|i| format!("{day}-{i:02}")).collect();
        let held: String = texts.iter().map(|t| line(at, Level::Info, t)).collect();
        let end = if day < 4 { ".gz" } else { "" };
        put(tmp.path(), &format!("2027010{day}-000.jsonl{end}"), &held, at);
        want.extend(texts);
    }
    for limit in [0, 1, 9, 10, 11, 100, 185, 999] {
        let mut out = Busy {
            log: Log::open(Options {
                sweep: Sweep::Off,
                ..Options::new(tmp.path())
            }),
            out: Vec::new(),
            writes: Cell::new(0),
        };
        let here = Here { held: 10, ..JAPAN };
        let given = args(&["--grep", "-", "--limit", &limit.to_string()]);
        super::run(Some(tmp.path()), &given, &here, &mut out, &mut io::sink()).unwrap();
        let said = String::from_utf8(out.out).unwrap();
        let said: Vec<&str> = said.lines().map(|l| l.rsplit(' ').next().unwrap()).collect();
        let most = if limit == 0 { want.len() } else { limit.min(want.len()) };
        assert_eq!(said, want[want.len() - most..], "--limit {limit}");
        assert!(out.writes.get() > 0);
    }
}

#[test]
fn what_is_no_argument_is_told_with_how_it_is_used() {
    let tmp = tempdir();
    for (given, why) in [
        (&["--since"][..], "--since"),
        (&["--since", "yesterday"], "yesterday"),
        (&["--since", "2027-02-29"], "2027-02-29"),
        (&["--until", "24:00"], "24:00"),
        (&["--until", "2027-01-02 1:00"], "1:00"),
        (&["--until", "12:04:05,6"], "12:04:05,6"),
        (&["--level", "bad"], "bad"),
        (&["--limit", "-1"], "-1"),
        (&["--json=1"], "--json=1"),
        (&["--follow"], "--follow"),
        (&["hub"], "hub"),
    ] {
        let said = super::run(Some(tmp.path()), &args(given), &JAPAN, &mut io::sink(), &mut io::sink());
        let said = said.unwrap_err();
        assert!(said.contains(why) && said.contains(LOGS_ARGS), "{given:?}: {said}");
    }
}

#[test]
fn where_there_are_no_lines_it_says_so_and_does_not_fail() {
    let tmp = tempdir();
    let none = tmp.path().join("none");
    let (out, err) = run(Some(&none), &JAPAN, &[]);
    assert_eq!(out, "");
    assert!(err.contains(&none.display().to_string()), "{err}");

    let (out, err) = run(None, &JAPAN, &["--json"]);
    assert_eq!(out, "");
    assert!(err.contains("turned off"), "{err}");

    put(tmp.path(), "20270102-000.jsonl", &line(NOW, Level::Info, "a"), NOW);
    let (out, err) = run(Some(tmp.path()), &JAPAN, &["--grep", "nothing"]);
    assert_eq!(out, "");
    assert!(!err.is_empty());
}

struct Broken(io::ErrorKind);

impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(self.0.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(self.0.into())
    }
}

#[test]
fn it_ends_as_who_reads_it_does_and_any_other_failure_to_print_is_told() {
    let tmp = tempdir();
    put(tmp.path(), "20270102-000.jsonl", &line(NOW, Level::Info, "a"), NOW);
    let to = |kind: io::ErrorKind| super::run(Some(tmp.path()), &[], &JAPAN, &mut Broken(kind), &mut io::sink());
    assert_eq!(to(io::ErrorKind::BrokenPipe), Ok(()));
    assert!(to(io::ErrorKind::StorageFull).is_err());
}

/// Puts lines of these times (UTC) there, whose texts are a, b, c and so on.
fn put_at(dir: &Path, times: &[&str]) {
    let times: Vec<i64> = times.iter().map(|t| parse_iso(t).unwrap()).collect();
    let texts = ('a'..='z').map(String::from);
    let held: String = times
        .iter()
        .zip(texts)
        .map(|(t, text)| line(*t, Level::Info, &text))
        .collect();
    put(dir, "20260901-000.jsonl", &held, *times.last().unwrap());
}

/// The texts of the lines that the command prints, where the clocks are `offset` ahead.
fn picked(dir: &Path, offset: &dyn Fn(i64) -> i64, given: &[&str]) -> String {
    let here = Here { offset, ..JAPAN };
    let (out, err) = run(Some(dir), &here, given);
    assert_eq!(err, "", "{given:?}");
    out.lines().map(|l| l.rsplit(' ').next().unwrap()).collect()
}

fn is_no_time(dir: &Path, offset: &dyn Fn(i64) -> i64, given: &[&str]) {
    let here = Here { offset, ..JAPAN };
    let said = super::run(Some(dir), &args(given), &here, &mut io::sink(), &mut io::sink()).unwrap_err();
    assert!(said.contains(given[1]) && said.contains(LOGS_ARGS), "{given:?}: {said}");
}

// America/Santiago, where the clocks go from 24:00 of 2026-09-05 to 01:00.
#[test]
fn a_day_begins_at_its_first_moment_where_the_clocks_have_no_midnight() {
    let change = parse_iso("2026-09-06T04:00:00.000Z").unwrap();
    let zone = |t: i64| if t < change { -4 * HOUR } else { -3 * HOUR };
    let tmp = tempdir();
    put_at(
        tmp.path(),
        &[
            "2026-09-05T03:59:59.999Z",
            "2026-09-05T04:00:00.000Z",
            "2026-09-06T03:59:59.999Z",
            "2026-09-06T04:00:00.000Z",
            "2026-09-07T02:59:59.999Z",
            "2026-09-07T03:00:00.000Z",
        ],
    );
    let of = |given: &[&str]| picked(tmp.path(), &zone, given);
    assert_eq!(of(&["--since", "2026-09-06"]), "def");
    assert_eq!(of(&["--until", "2026-09-05"]), "abc");
    assert_eq!(of(&["--since", "2026-09-05", "--until", "2026-09-05"]), "bc");
    assert_eq!(of(&["--since", "2026-09-06", "--until", "2026-09-06"]), "de");
    assert_eq!(of(&["--since", "2026-09-06 01:00"]), "def");
    is_no_time(tmp.path(), &zone, &["--since", "2026-09-06 00:00"]);
    is_no_time(tmp.path(), &zone, &["--until", "2026-09-06 00:59:59.999"]);
}

// America/New_York, where the clocks go from 02:00 to 03:00 on 2027-03-14, and from 02:00 back to 01:00 on 2027-11-07.
#[test]
fn a_time_that_the_clocks_skip_is_none_and_one_that_they_show_twice_is_taken_as_the_wider() {
    let summer = ["2027-03-14T07:00:00.000Z", "2027-11-07T06:00:00.000Z"].map(|t| parse_iso(t).unwrap());
    let zone = |t: i64| {
        if (summer[0]..summer[1]).contains(&t) {
            -4 * HOUR
        } else {
            -5 * HOUR
        }
    };
    let tmp = tempdir();
    put_at(
        tmp.path(),
        &[
            "2027-03-14T06:59:59.999Z",
            "2027-03-14T07:00:00.000Z",
            "2027-11-07T05:29:59.999Z",
            "2027-11-07T05:30:00.000Z",
            "2027-11-07T06:29:59.999Z",
            "2027-11-07T06:30:00.000Z",
        ],
    );
    let of = |given: &[&str]| picked(tmp.path(), &zone, given);
    for name in ["--since", "--until"] {
        for time in ["2027-03-14 02:30", "2027-03-14 02:00", "2027-03-14T02:59:59.999"] {
            is_no_time(tmp.path(), &zone, &[name, time]);
        }
    }
    assert_eq!(of(&["--since", "2027-03-14 01:59:59.999"]), "abcdef");
    assert_eq!(of(&["--since", "2027-03-14 03:00"]), "bcdef");
    assert_eq!(of(&["--since", "2027-11-07 01:30"]), "def");
    assert_eq!(of(&["--until", "2027-11-07 01:30"]), "abcde");
    assert_eq!(of(&["--since", "2027-11-07"]), "cdef");
    assert_eq!(of(&["--until", "2027-11-06"]), "ab");
}

#[test]
fn files_that_cannot_be_read_are_told_of_in_one_line_and_it_fails_when_none_can_be() {
    let tmp = tempdir();
    for name in ["20270101-000.jsonl.gz", "20270101-001.jsonl.gz"] {
        fs::write(tmp.path().join(name), "not compressed").unwrap();
    }
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let said = super::run(Some(tmp.path()), &[], &JAPAN, &mut out, &mut err).unwrap_err();
    assert!(out.is_empty() && err.is_empty());
    let told = |said: &str| {
        let words = ["2 ", "20270101-001", tmp.path().to_str().unwrap()];
        said.lines().count() == 1 && words.iter().all(|w| said.contains(w))
    };
    assert!(told(&said), "{said}");

    put(tmp.path(), "20270102-000.jsonl", &line(NOW, Level::Info, "a"), NOW);
    let (out, err) = run(Some(tmp.path()), &JAPAN, &[]);
    assert!(out.ends_with(" a\n") && told(&err), "{out}{err}");
    let (out, err) = run(Some(tmp.path()), &JAPAN, &["--grep", "nothing"]);
    assert_eq!((out.as_str(), err.lines().count()), ("", 2), "{err}");
    // They are not looked at: what was asked for is newer.
    let (out, err) = run(Some(tmp.path()), &JAPAN, &["--limit", "1"]);
    assert!(out.ends_with(" a\n") && err.is_empty(), "{out}{err}");
}

#[cfg(unix)]
#[test]
fn what_this_user_may_not_open_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    if gasho_os::machine::is_root() {
        return;
    }
    let tmp = tempdir();
    let file = tmp.path().join("20270102-000.jsonl");
    fs::write(&file, line(NOW, Level::Info, "a")).unwrap();
    let may = |path: &Path, mode: u32| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    let fails = || super::run(Some(tmp.path()), &[], &JAPAN, &mut io::sink(), &mut io::sink());
    may(&file, 0);
    let of_the_file = fails();
    may(&file, 0o600);
    // What is in the folder is listed, and cannot be looked at.
    may(tmp.path(), 0o400);
    let of_the_folder = fails();
    may(tmp.path(), 0o700);
    for said in [of_the_file, of_the_folder] {
        let said = said.unwrap_err();
        assert!(said.contains("20270102-000") && said.contains("denied"), "{said}");
    }
    assert!(fails().is_ok());
}
