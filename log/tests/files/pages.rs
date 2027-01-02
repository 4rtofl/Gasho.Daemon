// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The pages that are read for others (log.get of protocol.ts), in a thread of their own.
use std::sync::mpsc;
use std::time::Duration;

use gasho_log::{Level, Log, Pages, Query, Redactor};

use crate::common::{At, NOW, options, tempdir, until};

const WAIT: Duration = Duration::from_secs(60);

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
    let read = || {
        let (says, said) = mpsc::channel();
        assert!(pages.ask(Query::default(), move |p| says.send(p.unwrap()).unwrap()));
        said.recv_timeout(WAIT).unwrap().lines.remove(0).text
    };
    assert_eq!(read(), "asked by contoso-7 again");
    redactor.add_secret("contoso-7");
    assert_eq!(read(), "asked by … again");
}
