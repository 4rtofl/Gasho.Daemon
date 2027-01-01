// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fs;
use std::time::{Duration, Instant};

use gasho_log::{Level, Log, Sweep};
use tempfile::tempdir;

use crate::common::{At, DAY, NOW, names, options, put_gz, text, texts};

#[test]
fn the_day_before_is_compressed_whole_once_a_line_of_the_next_day_is_written() {
    for thread in [false, true] {
        let tmp = tempdir().unwrap();
        let clock = At::new(NOW);
        let mut o = options(tmp.path(), &clock);
        if thread {
            o.sweep = Sweep::Thread;
        }
        let log = Log::open(o);
        for text in ["one", "two", "three"] {
            log.write(Level::Info, "x", text);
        }
        let before = text(tmp.path(), "20270102-000.jsonl");
        clock.add(DAY);
        log.write(Level::Info, "x", "four");
        if thread {
            let until = Instant::now() + Duration::from_secs(30);
            while names(tmp.path()) != ["20270102-000.jsonl.gz", "20270103-000.jsonl"] {
                assert!(Instant::now() < until, "{:?}", names(tmp.path()));
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            let done = log.sweep_now().unwrap();
            assert_eq!((done.sealed, done.repaired, done.removed), (1, 0, 0));
            assert_eq!(names(tmp.path()), ["20270102-000.jsonl.gz", "20270103-000.jsonl"]);
        }
        assert_eq!(text(tmp.path(), "20270102-000.jsonl.gz"), before);
        assert_eq!(texts(tmp.path(), "20270103-000.jsonl"), ["four"]);
    }
}

#[test]
fn only_what_is_older_than_30_days_is_removed() {
    let tmp = tempdir().unwrap();
    let clock = At::new(NOW);
    let log = Log::open(options(tmp.path(), &clock));
    log.write(Level::Info, "x", "one");
    // 2027-01-03 will be today: 40, 31, 30 and 29 days before, compressed or left by a process that ended.
    put_gz(tmp.path(), "20261124-000.jsonl.gz", "old\n");
    fs::write(tmp.path().join("20261124-001.jsonl"), "old\n").unwrap();
    put_gz(tmp.path(), "20261203-000.jsonl.gz", "old\n");
    put_gz(tmp.path(), "20261204-000.jsonl.gz", "kept\n");
    fs::write(tmp.path().join("20261205-000.jsonl"), "kept\n").unwrap();
    // Not the log's.
    for name in [
        "20261124-000.jsonl.bak",
        "20261124-0.jsonl.gz",
        "20261399-000.jsonl.gz",
        "notes.txt",
    ] {
        fs::write(tmp.path().join(name), "mine").unwrap();
    }
    clock.add(DAY);
    log.write(Level::Info, "x", "two");
    let done = log.sweep_now().unwrap();
    assert_eq!(done.removed, 3);
    assert_eq!(
        names(tmp.path()),
        [
            "20261124-0.jsonl.gz",
            "20261124-000.jsonl.bak",
            "20261204-000.jsonl.gz",
            "20261205-000.jsonl.gz",
            "20261399-000.jsonl.gz",
            "20270102-000.jsonl.gz",
            "20270103-000.jsonl",
            "notes.txt",
        ]
    );
    assert_eq!(text(tmp.path(), "20261205-000.jsonl.gz"), "kept\n");
}

#[test]
fn past_the_total_the_oldest_go_first_and_the_one_being_written_stays() {
    let tmp = tempdir().unwrap();
    let clock = At::new(NOW);
    for day in 27..=31 {
        fs::write(tmp.path().join(format!("202612{day}-000.jsonl.gz")), [0; 400]).unwrap();
    }
    let mut o = options(tmp.path(), &clock);
    o.limits.total_bytes = 1000;
    let log = Log::open(o);
    log.write(Level::Info, "x", "now");
    assert_eq!(log.sweep_now().unwrap().removed, 3);
    assert_eq!(
        names(tmp.path()),
        ["20261230-000.jsonl.gz", "20261231-000.jsonl.gz", "20270102-000.jsonl"]
    );
    drop(log);

    // Larger than the total by itself.
    let mut o = options(tmp.path(), &clock);
    o.limits.total_bytes = 1;
    let log = Log::open(o);
    log.write(Level::Info, "x", "later");
    assert_eq!(log.sweep_now().unwrap().removed, 2);
    assert_eq!(texts(tmp.path(), "20270102-000.jsonl"), ["now", "later"]);
}

#[test]
fn a_segment_that_another_log_writes_is_left_until_that_one_ends() {
    let tmp = tempdir().unwrap();
    let clock = At::new(NOW);
    let a = Log::open(options(tmp.path(), &clock));
    a.write(Level::Info, "a", "one");
    let b = Log::open(options(tmp.path(), &clock));
    b.write(Level::Info, "b", "one");
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl", "20270102-001.jsonl"]);
    clock.add(40 * DAY);
    b.write(Level::Info, "b", "two");
    // a's is 40 days old, and a still has it.
    assert_eq!(b.sweep_now().unwrap().removed, 1);
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl", "20270211-000.jsonl"]);
    a.write(Level::Info, "a", "two");
    assert_eq!(texts(tmp.path(), "20270211-001.jsonl"), ["two"]);
    assert_eq!(b.sweep_now().unwrap().removed, 1);
    assert_eq!(names(tmp.path()), ["20270211-000.jsonl", "20270211-001.jsonl"]);
}

#[test]
fn a_sweep_that_ended_on_the_way_is_put_right() {
    let tmp = tempdir().unwrap();
    let whole = "one\ntwo\n";
    // Ended while it compressed.
    fs::write(tmp.path().join("20261230-000.jsonl"), whole).unwrap();
    fs::write(tmp.path().join("20261230-000.jsonl.gz.tmp"), "half").unwrap();
    // Ended before it removed the one it had compressed, which a process then went on with.
    fs::write(tmp.path().join("20261231-000.jsonl"), whole).unwrap();
    put_gz(tmp.path(), "20261231-000.jsonl.gz", "one\n");
    let log = Log::open(options(tmp.path(), &At::new(NOW)));
    log.write(Level::Info, "x", "now");
    let done = log.sweep_now().unwrap();
    assert_eq!((done.sealed, done.repaired, done.removed), (1, 1, 0));
    assert_eq!(
        names(tmp.path()),
        ["20261230-000.jsonl.gz", "20261231-000.jsonl.gz", "20270102-000.jsonl"]
    );
    assert_eq!(text(tmp.path(), "20261230-000.jsonl.gz"), whole);
    assert_eq!(text(tmp.path(), "20261231-000.jsonl.gz"), whole);
    let again = log.sweep_now().unwrap();
    assert_eq!((again.sealed, again.repaired, again.removed), (0, 0, 0));
}
