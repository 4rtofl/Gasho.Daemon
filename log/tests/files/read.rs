// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fs;
use std::path::Path;

use gasho_log::{Cursor, Level, Log, Page, Query, Reader};

use crate::common::{At, DAY, NOW, names, options, put_gz, tempdir, written_at};

fn line(at: &str, level: &str, text: &str) -> String {
    format!("{{\"at\":\"{at}\",\"level\":\"{level}\",\"from\":\"x\",\"text\":\"{text}\"}}\n")
}

fn said(p: &Page) -> Vec<&str> {
    p.lines.iter().map(|l| l.text.as_str()).collect()
}

/// Every page from `q` on: the texts, and how many pages there were. Each must go on to what is older.
fn all(dir: &Path, mut q: Query) -> (Vec<String>, usize) {
    let mut reader = Reader::new(dir);
    let (mut out, mut pages) = (Vec::new(), 0);
    loop {
        let p = reader.page(&q).unwrap();
        pages += 1;
        out.extend(p.lines.into_iter().map(|l| l.text));
        let Some(next) = p.next else { return (out, pages) };
        assert!(q.before.is_none_or(|b| next < b), "{next} is not before {:?}", q.before);
        q.before = Some(next);
    }
}

#[test]
fn pages_go_on_past_a_switch_and_a_sweep_without_a_gap_or_a_line_twice() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    let mut o = options(tmp.path(), &clock);
    o.limits.segment_bytes = 300;
    let log = Log::open(o);
    let write = |from: usize, to: usize| {
        for i in from..to {
            clock.add(1000);
            log.write(Level::Info, "x", &i.to_string());
        }
    };
    write(0, 40);
    let mut reader = Reader::new(tmp.path());
    let mut got = Vec::new();
    let mut q = Query {
        limit: 7,
        ..Query::default()
    };
    let mut pages = 0;
    loop {
        let p = reader.page(&q).unwrap();
        got.extend(p.lines.iter().map(|l| l.text.parse::<usize>().unwrap()));
        // Between two pages, more is written, and what is full is compressed.
        pages += 1;
        if pages < 4 {
            write(40 + 20 * pages, 60 + 20 * pages);
            log.sweep_now().unwrap();
        }
        match p.next {
            Some(next) => q.before = Some(next),
            None => break,
        }
    }
    assert!(names(tmp.path()).iter().any(|n| n.ends_with(".gz")));
    assert_eq!(got, (0..40).rev().collect::<Vec<_>>());
    assert!(reader.page(&Query::default()).unwrap().next.is_none());
}

#[test]
fn lines_are_found_by_level_words_and_time() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    let log = Log::open(options(tmp.path(), &clock));
    for (level, from, text) in [
        (Level::Info, "start", "gasho-x started"),
        (Level::Warn, "hub_client", "Cannot connect"),
        (Level::Error, "panic", "no way"),
    ] {
        log.write(level, from, text);
        clock.add(DAY);
    }
    for (i, name) in names(tmp.path()).iter().enumerate() {
        written_at(tmp.path(), name, NOW + i as i64 * DAY);
    }
    let found = |q: Query| all(tmp.path(), q).0;
    let q = Query::default;
    assert_eq!(found(q()), ["no way", "Cannot connect", "gasho-x started"]);
    let warn = Some(Level::Warn);
    assert_eq!(found(Query { min_level: warn, ..q() }), ["no way", "Cannot connect"]);
    let word = |w: &str| Some(w.to_string());
    assert_eq!(
        found(Query {
            contains: word("cannot"),
            ..q()
        }),
        ["Cannot connect"]
    );
    assert_eq!(
        found(Query {
            contains: word("HUB_"),
            ..q()
        }),
        ["Cannot connect"]
    );
    assert!(
        found(Query {
            contains: word("nothing"),
            ..q()
        })
        .is_empty()
    );
    // From since on, and before until.
    let (second, third) = (Some(NOW + DAY), Some(NOW + 2 * DAY));
    assert_eq!(
        found(Query {
            since_ms: second,
            ..q()
        }),
        ["no way", "Cannot connect"]
    );
    assert_eq!(
        found(Query { until_ms: third, ..q() }),
        ["Cannot connect", "gasho-x started"]
    );
    assert_eq!(
        found(Query {
            since_ms: second,
            until_ms: third,
            ..q()
        }),
        ["Cannot connect"]
    );
}

#[test]
fn a_page_ends_at_each_of_its_limits_and_the_next_goes_on_from_there() {
    let tmp = tempdir();
    let clock = At::new(NOW);
    let mut o = options(tmp.path(), &clock);
    o.limits.segment_bytes = 500;
    let log = Log::open(o);
    for i in 0..30 {
        log.write(Level::Info, "x", &format!("{i:02}"));
    }
    log.sweep_now().unwrap();
    let want: Vec<String> = (0..30).rev().map(|i| format!("{i:02}")).collect();
    let q = Query::default;
    assert_eq!(all(tmp.path(), q()), (want.clone(), 1));
    assert_eq!(all(tmp.path(), Query { limit: 10, ..q() }), (want.clone(), 3));
    // 3 bytes of text and origin a line.
    assert_eq!(all(tmp.path(), Query { text_bytes: 15, ..q() }), (want.clone(), 6));
    for (limit, scan_bytes, text_bytes) in [
        (0, 1 << 20, 1 << 20),
        (99, 1, 1 << 20),
        (99, 200, 1 << 20),
        (99, 1 << 20, 1),
    ] {
        let (got, pages) = all(
            tmp.path(),
            Query {
                limit,
                scan_bytes,
                text_bytes,
                ..q()
            },
        );
        assert_eq!(got, want);
        assert!(pages >= 10, "{pages}");
    }
    // Nothing found: each page still says where it got to.
    let (got, pages) = all(
        tmp.path(),
        Query {
            scan_bytes: 200,
            contains: Some("none".into()),
            ..q()
        },
    );
    assert!(got.is_empty() && pages >= 10, "{pages}");
}

#[test]
fn a_segment_that_is_gone_is_passed_over() {
    let tmp = tempdir();
    for day in 1..=3 {
        let at = format!("2027-01-0{day}T00:00:00.000Z");
        put_gz(
            tmp.path(),
            &format!("2027010{day}-000.jsonl.gz"),
            &(line(&at, "info", &format!("{day}a")) + &line(&at, "info", &format!("{day}b"))),
        );
    }
    let mut reader = Reader::new(tmp.path());
    let q = Query {
        limit: 3,
        ..Query::default()
    };
    let first = reader.page(&q).unwrap();
    assert_eq!(said(&first), ["3b", "3a", "2b"]);
    fs::remove_file(tmp.path().join("20270102-000.jsonl.gz")).unwrap();
    // Another reader, which does not hold what was unpacked.
    let rest = Reader::new(tmp.path())
        .page(&Query {
            before: first.next,
            ..q
        })
        .unwrap();
    assert_eq!(said(&rest), ["1b", "1a"]);
    assert_eq!(rest.next, None);
}

#[test]
fn what_is_no_line_is_passed_over_and_counted_and_other_files_are_not_read() {
    let tmp = tempdir();
    let at = "2027-01-02T00:00:00.000Z";
    let more = format!("{{\"new\":[1],\"at\":\"{at}\",\"level\":\"warn\",\"from\":\"y\",\"text\":\"more\"}}\n");
    let held = [
        line(at, "info", "one"),
        "{\"at\":\"2027-01-02T00\n".into(),
        // A line that a panic set apart.
        "\n".into(),
        more,
        line(at, "loud", "no such level"),
        line("yesterday", "info", "no such time"),
        line(at, "info", "two"),
        // Being written.
        "{\"at\":\"2027".into(),
    ];
    fs::write(tmp.path().join("20270102-000.jsonl"), held.concat()).unwrap();
    for name in [
        "20270102-00.jsonl",
        "20270102-0001.jsonl",
        "x20270102-001.jsonl",
        "20270102-001.jsonl.gz.0123456789abcdef.tmp",
    ] {
        fs::write(tmp.path().join(name), line(at, "info", "not the log's")).unwrap();
    }
    let p = Reader::new(tmp.path()).page(&Query::default()).unwrap();
    assert_eq!(said(&p), ["two", "more", "one"]);
    assert_eq!((p.skipped, p.next), (3, None));
}

// A panic writes to the segment that is open, whatever the day is by then.
#[test]
fn a_line_of_a_later_day_than_its_segment_is_found_by_its_time() {
    let tmp = tempdir();
    let today = NOW - NOW % DAY;
    let at = "2027-01-02T00:00:05.000Z";
    let before = line("2027-01-01T10:00:00.000Z", "info", "the day before");
    fs::write(
        tmp.path().join("20270101-000.jsonl"),
        before.clone() + "\n" + &line(at, "error", "panicked"),
    )
    .unwrap();
    written_at(tmp.path(), "20270101-000.jsonl", today + 5000);
    fs::write(tmp.path().join("20270101-001.jsonl"), &before).unwrap();
    written_at(tmp.path(), "20270101-001.jsonl", today - DAY / 2);
    // Written long before: it is not even looked at.
    fs::write(tmp.path().join("20261231-000.jsonl.gz"), "not compressed").unwrap();
    written_at(tmp.path(), "20261231-000.jsonl.gz", today - DAY);
    let q = Query {
        since_ms: Some(today),
        ..Query::default()
    };
    let p = Reader::new(tmp.path()).page(&q).unwrap();
    assert_eq!((said(&p), p.skipped), (vec!["panicked"], 0));
    // Compressed, it is as old as it was.
    let log = Log::open(options(tmp.path(), &At::new(NOW)));
    log.sweep_now().unwrap();
    assert!(names(tmp.path()).contains(&"20270101-000.jsonl.gz".to_string()));
    let p = Reader::new(tmp.path()).page(&q).unwrap();
    assert_eq!((said(&p), p.skipped), (vec!["panicked"], 0));
}

// What log.get of protocol.ts asks for, be it gasho-daemon or gasho-senju that is asked.
#[test]
fn what_a_screen_asks_for_is_kept_within_what_one_answer_may_hold() {
    for (limit, want) in [
        (i64::MIN, 1),
        (0, 1),
        (1, 1),
        (200, 200),
        (500, 500),
        (501, 500),
        (i64::MAX, 500),
    ] {
        assert_eq!(Query::asked(None, None, limit).unwrap().limit, want);
    }
    let q = Query::asked(Some("20270102-003:48211"), Some("word".into()), 10).unwrap();
    assert_eq!(q.before, Some("20270102-003:48211".parse().unwrap()));
    assert_eq!(q.contains.as_deref(), Some("word"));
    assert_eq!((q.scan_bytes, q.text_bytes), (8 << 20, 64 << 10));
    assert_eq!((q.since_ms, q.until_ms, q.min_level), (None, None, None));
    let long = "あ".repeat(200);
    assert!(Query::asked(None, Some(long.clone()), 1).is_some());
    assert!(Query::asked(None, Some(long + "x"), 1).is_none());
    for cursor in ["", "20270102-003", "../20270102-003:1", "logs/20270102-003:1"] {
        assert!(Query::asked(Some(cursor), None, 1).is_none(), "{cursor}");
    }
}

// By when it was last written to, which the system may tell as two seconds earlier than it was; whatever its day is.
#[test]
fn a_segment_is_read_for_a_period_by_when_it_was_written_and_by_nothing_else() {
    let tmp = tempdir();
    for (day, before, text) in [
        (20_261_230, 2001, "no line"),
        (20_261_231, 1999, "the day is long before"),
        (20_270_101, 0, "the day is before"),
        (20_270_102, 2001, "no line"),
        (20_270_103, 2001, "no line"),
    ] {
        let name = format!("{day}-000.jsonl");
        // What is no line is counted, if it is looked at.
        let held = if text == "no line" {
            "no line\n".into()
        } else {
            line("2027-01-02T12:00:00.000Z", "info", text)
        };
        fs::write(tmp.path().join(&name), held).unwrap();
        written_at(tmp.path(), &name, NOW - before);
    }
    let q = Query {
        since_ms: Some(NOW),
        ..Query::default()
    };
    let p = Reader::new(tmp.path()).page(&q).unwrap();
    assert_eq!(said(&p), ["the day is before", "the day is long before"]);
    assert_eq!((p.skipped, p.next), (0, None));
}

// A link may lead anywhere, and what is no file may have who opens it wait for ever.
#[cfg(unix)]
#[test]
fn what_is_no_file_is_not_opened_whatever_its_name_is() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let tmp = tempdir();
    let at = "2027-01-02T00:00:00.000Z";
    let [a, b, c] = [0, 1, 2].map(|n| tmp.path().join(format!("20270102-00{n}.jsonl")));
    fs::write(tmp.path().join("elsewhere"), line(at, "info", "not the log's")).unwrap();
    symlink(tmp.path().join("elsewhere"), &a).unwrap();
    put_gz(tmp.path(), "20270102-000.jsonl.gz", &line(at, "info", "one"));
    let _socket = UnixListener::bind(&b).unwrap();
    put_gz(tmp.path(), "20270102-001.jsonl.gz", &line(at, "info", "two"));
    symlink(tmp.path().join("elsewhere"), &c).unwrap();
    let p = Reader::new(tmp.path()).page(&Query::default()).unwrap();
    assert_eq!((said(&p), p.skipped), (vec!["two", "one"], 0));
}

#[test]
fn a_compressed_segment_that_is_broken_is_read_as_far_as_it_goes_and_told_of_each_time() {
    let tmp = tempdir();
    let at = "2027-01-02T00:00:00.000Z";
    let whole: String = (0..2000).map(|i| line(at, "info", &i.to_string())).collect();
    put_gz(tmp.path(), "20270102-000.jsonl.gz", &whole);
    let file = tmp.path().join("20270102-000.jsonl.gz");
    let bytes = fs::read(&file).unwrap();
    fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    let mut reader = Reader::new(tmp.path());
    for _ in 0..2 {
        let p = reader.page(&Query::default()).unwrap();
        assert!(!p.lines.is_empty());
        assert_eq!(p.skipped, 1);
    }
}

// A page that has looked at enough says where it got to, be it within what is no line.
#[test]
fn what_has_no_line_break_is_passed_over_a_piece_at_a_time() {
    let tmp = tempdir();
    let at = "2027-01-02T00:00:00.000Z";
    let long = "x".repeat(5 << 20);
    let held = [
        line(at, "info", "one"),
        long.clone(),
        "\n".into(),
        line(at, "info", "two"),
        long,
    ]
    .concat();
    fs::write(tmp.path().join("20270102-000.jsonl"), &held).unwrap();
    put_gz(tmp.path(), "20270101-000.jsonl.gz", &held);
    let q = Query {
        scan_bytes: 1,
        ..Query::default()
    };
    let (got, pages) = all(tmp.path(), q);
    assert_eq!(got, ["two", "one", "two", "one"]);
    assert!((20..100).contains(&pages), "{pages}");
    let p = Reader::new(tmp.path()).page(&Query::default()).unwrap();
    assert!(said(&p).starts_with(&["two"]));
}

#[test]
fn a_folder_that_is_not_there_has_no_lines() {
    let tmp = tempdir();
    let p = Reader::new(tmp.path().join("none")).page(&Query::default()).unwrap();
    assert!(p.lines.is_empty() && p.next.is_none());
}

#[test]
fn a_cursor_is_written_and_read_and_nothing_else_is_one() {
    for text in ["20270102-003:48211", "20270102-1000:0"] {
        assert_eq!(text.parse::<Cursor>().unwrap().to_string(), text);
    }
    for text in [
        "",
        "20270102-003",
        "20270102-03:1",
        "20271302-003:1",
        "20270102-003:-1",
        "20270102-003:+1",
        "x",
    ] {
        assert!(text.parse::<Cursor>().is_err(), "{text}");
    }
    let of = |t: &str| t.parse::<Cursor>().unwrap();
    assert!(of("20270102-999:5") < of("20270102-1000:0"));
}
