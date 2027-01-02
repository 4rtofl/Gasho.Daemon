// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::cell::Cell;
use std::fs::{self, File};
use std::time::{Duration, UNIX_EPOCH};

use flate2::write::GzEncoder;

use super::*;
use crate::step::tempdir;
use crate::time::iso;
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
    let today = line(NOW, Level::Warn, "文\nつづき").replace("\"}", "\",\"later\": [1]}");
    put(tmp.path(), "20270102-000.jsonl", &today, NOW);
    let want = "2027-01-01 12:04:05.678 info hub: 起動\n2027-01-02 12:04:05.678 warn hub: 文\n    つづき\n";
    assert_eq!(run(Some(tmp.path()), &JAPAN, &[]), (want.into(), String::new()));
    assert!(today.contains("later"));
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
            assert_eq!(utc_of(t + zone(t), zone), t, "{}", (t - change) as f64 / HOUR as f64);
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
