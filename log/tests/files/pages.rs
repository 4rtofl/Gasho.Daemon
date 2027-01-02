// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The pages that are read for others (log.get of protocol.ts), in a thread of their own.
use std::fs;
use std::sync::mpsc;
use std::time::Duration;

use gasho_log::{Level, Line, Log, Page, Pages, Query, Redactor};

use crate::common::{At, NOW, options, pack, tempdir, until};

const WAIT: Duration = Duration::from_secs(60);

fn read(pages: &Pages, q: Query) -> Page {
    let (says, said) = mpsc::channel();
    assert!(pages.ask(q, move |p| says.send(p.unwrap()).unwrap()));
    said.recv_timeout(WAIT).unwrap()
}

/// What a screen asks for.
fn asked(contains: Option<&str>) -> Query {
    Query::asked(None, contains.map(Into::into), 500).unwrap()
}

/// Every page from the newest line on: how many lines each has, and how many bytes of text.
fn sizes(pages: &Pages, mut q: Query) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    loop {
        let p = read(pages, q.clone());
        let size = |l: &Line| l.text.len() + l.from.len();
        out.push((p.lines.len(), p.lines.iter().map(size).sum()));
        if p.next.is_none() {
            return out;
        }
        q.before = p.next;
    }
}

/// A line of a segment with this much text, its origin included.
fn line(size: usize) -> String {
    let line = Line {
        at: "2027-01-02T00:00:00.000Z".into(),
        level: Level::Info,
        from: "x".into(),
        text: "a".repeat(size - 1),
    };
    line.to_json() + "\n"
}

#[test]
fn one_page_is_read_at_a_time_in_turn_and_eight_wait_at_most() {
    let tmp = tempdir();
    Log::open(options(tmp.path(), &At::new(NOW))).write(Level::Info, "x", "one");
    let pages = Pages::new(tmp.path(), Redactor::new());
    let (held, hold) = mpsc::channel::<()>();
    let (begins, begun) = mpsc::channel();
    assert!(pages.ask(Query::default(), move |p| {
        begins.send(p.unwrap().lines.len()).unwrap();
        // Until `held` is dropped.
        let _ = hold.recv();
    }));
    assert_eq!(begun.recv_timeout(WAIT).unwrap(), 1);

    let (says, said) = mpsc::channel();
    let ask = |n: usize| {
        let says = says.clone();
        pages.ask(Query::default(), move |p| {
            says.send((n, p.unwrap().lines.len())).unwrap()
        })
    };
    for n in 0..8 {
        assert!(ask(n), "{n}");
    }
    assert!(!ask(8));
    assert!(said.try_recv().is_err());
    drop(held);
    for n in 0..8 {
        assert_eq!(said.recv_timeout(WAIT).unwrap(), (n, 1));
    }
    until("room for one more", || ask(9).then_some(()));
    assert_eq!(said.recv_timeout(WAIT).unwrap(), (9, 1));
}

#[test]
fn a_secret_that_was_told_since_is_hidden_in_what_was_written_before() {
    let tmp = tempdir();
    Log::open(options(tmp.path(), &At::new(NOW))).write(Level::Info, "x", "asked by contoso-7 again");
    let redactor = Redactor::new();
    let pages = Pages::new(tmp.path(), redactor.clone());
    let text = || read(&pages, Query::default()).lines.remove(0).text;
    assert_eq!(text(), "asked by contoso-7 again");
    redactor.add_secret("contoso-7");
    assert_eq!(text(), "asked by … again");
}

// Who may ask for a text would else find out what was hidden, a letter at a time.
#[test]
fn what_is_hidden_is_not_found_by_all_of_it_or_by_any_part() {
    // None of its letters is anywhere else in the lines.
    const SECRET: &str = "zq7-kvj-93z";
    let tmp = tempdir();
    let log = Log::open(options(tmp.path(), &At::new(NOW)));
    log.write(Level::Info, "x", &format!("before: {SECRET} after"));
    log.write(Level::Info, &format!("of {SECRET}"), "three");
    let redactor = Redactor::new();
    let pages = Pages::new(tmp.path(), redactor.clone());
    let found = |part: &str| read(&pages, asked(Some(part))).lines.len();
    assert_eq!((found(SECRET), found("before: z"), found("OF ZQ7")), (2, 1, 1));
    redactor.add_secret(SECRET);
    for from in 0..SECRET.len() {
        for to in from + 1..=SECRET.len() {
            let part = &SECRET[from..to];
            assert_eq!(found(part), 0, "{part}");
        }
        let (start, end) = SECRET.split_at(from + 1);
        for part in [
            format!("before: {start}"),
            format!("of {start}"),
            format!("{}{end} after", &start[from..]),
        ] {
            assert_eq!(found(&part), 0, "{part}");
        }
    }
    // What a screen is shown is found, and with it what stands there instead.
    for part in ["before: … AFTER", "of …", "three"] {
        assert_eq!(found(part), 1, "{part}");
    }
    assert_eq!(found("…"), 2);
}

#[test]
fn how_much_was_hidden_does_not_change_what_a_page_holds() {
    let lines = |len: usize| {
        let tmp = tempdir();
        let log = Log::open(options(tmp.path(), &At::new(NOW)));
        let secret = "q".repeat(len);
        for _ in 0..100 {
            log.write(Level::Info, "x", &format!("{}{secret}", "a".repeat(1000)));
        }
        let redactor = Redactor::new();
        redactor.add_secret(&secret);
        read(&Pages::new(tmp.path(), redactor), asked(None)).lines
    };
    let short = lines(6);
    // 64 KiB of 1004 bytes each: 1000, those of "…", and the origin's.
    assert_eq!(short.len(), 65);
    assert!(short == lines(4000));
}

#[test]
fn an_answer_has_500_lines_at_most_however_many_are_asked_for() {
    let tmp = tempdir();
    fs::write(tmp.path().join("20270102-000.jsonl"), line(10).repeat(1001)).unwrap();
    let pages = Pages::new(tmp.path(), Redactor::new());
    for limit in [501, i64::MAX] {
        let q = Query::asked(None, None, limit).unwrap();
        assert_eq!(sizes(&pages, q), [(500, 5000), (500, 5000), (1, 10)], "{limit}");
    }
}

#[test]
fn an_answer_has_64_kib_of_text_at_most_unless_one_line_has_more() {
    const MOST: usize = 64 << 10;
    let tmp = tempdir();
    // The oldest first. Each that would go past it is the first of the next page.
    let lines = [
        line(10),
        line(MOST + 1),
        line(MOST - 1),
        line(1),
        line(MOST / 2 + 1),
        line(MOST / 2),
    ];
    fs::write(tmp.path().join("20270102-000.jsonl"), lines.concat()).unwrap();
    let pages = Pages::new(tmp.path(), Redactor::new());
    let want = [(1, MOST / 2), (2, MOST / 2 + 2), (1, MOST - 1), (1, MOST + 1), (1, 10)];
    assert_eq!(sizes(&pages, asked(None)), want);
}

#[test]
fn a_page_that_finds_nothing_looks_through_8_mib_and_says_where_it_got_to() {
    let tmp = tempdir();
    let long = line(8 << 10);
    let old = line(10).replace("aaa", "old");
    // 8 MiB, and what is older.
    let held = old.clone() + &long.repeat((8 << 20) / long.len() + 10);
    fs::write(tmp.path().join("20270102-000.jsonl"), held).unwrap();
    let pages = Pages::new(tmp.path(), Redactor::new());
    assert_eq!(sizes(&pages, asked(Some("old"))), [(0, 0), (1, 10)]);
    assert_eq!(sizes(&pages, asked(Some("none"))), [(0, 0), (0, 0)]);
}

// gasho-daemon ends at a panic as it is released, so that no page may bring one about.
#[test]
fn whatever_is_in_the_files_is_read_without_a_panic() {
    let tmp = tempdir();
    let redactor = Redactor::new();
    redactor.add_secret("秘密の-contoso-7");
    let pages = Pages::new(tmp.path(), redactor);
    let whole: String = (0..40)
        .map(|i| {
            let line = Line {
                at: "2027-01-02T00:00:00.000Z".into(),
                level: Level::Info,
                from: format!("モジュール{i}"),
                text: format!("秘密の-contoso-7 \"q\" \n\t https://a:b@contoso.example/?k={i} token={i} あいう"),
            };
            line.to_json() + "\n"
        })
        .collect();
    // xorshift: the same each time.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut lines = 0;
    for round in 0..200 {
        let mut held = whole.clone().into_bytes();
        let packed = round % 3 == 0;
        if packed {
            held = pack(&held);
        }
        for _ in 0..=below(12) {
            let at = below(held.len());
            match below(4) {
                0 => held.truncate(at.max(1)),
                1 => held.insert(at, b'\n'),
                2 => drop(held.drain(at..(at + below(200)).min(held.len() - 1).max(at))),
                _ => held[at] = below(256) as u8,
            }
        }
        for (name, is) in [("20270102-000.jsonl.gz", packed), ("20270102-000.jsonl", !packed)] {
            let path = tmp.path().join(name);
            let _ = fs::remove_file(&path);
            if is {
                fs::write(&path, &held).unwrap();
            }
        }
        let cursor = format!("20270102-000:{}", below(whole.len() + 100));
        for before in [None, Some(cursor.as_str())] {
            let mut q = Query::asked(before, (round % 2 == 0).then(|| "contoso".into()), 7).unwrap();
            loop {
                // A panic would be an Err.
                let p = read(&pages, q.clone());
                lines += p.lines.len();
                assert!(
                    p.lines.iter().all(|l| !l.text.contains("秘密の-contoso-7")),
                    "{round}: {p:?}"
                );
                let Some(next) = p.next else { break };
                assert!(q.before.is_none_or(|b| next < b), "{round}: {next}");
                q.before = Some(next);
            }
        }
    }
    assert!(lines > 500, "{lines}");
}
