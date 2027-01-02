// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The numbers of the tests are those of the conditions of 4rtofl/Gasho.Daemon#638; 6 is in daemon/tests/logs.rs, and 7 in
// log/tests/files/write.rs.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gasho_log::{Clock, Level, Limits, Log, Options, Query, Redactor, Sweep};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::trial::tests::{last_of, make};
use super::*;
use crate::util::now_ms;

const WAIT: Duration = Duration::from_secs(60);
const DAY: i64 = 86_400_000;

struct At(AtomicI64);

impl At {
    fn add(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for At {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A gasho-daemon with a log that begins at 10 o'clock (UTC) some days ago.
struct Trial {
    d: Arc<Daemon>,
    sent: UnboundedReceiver<String>,
    log: Log,
    clock: Arc<At>,
    asked: usize,
    dir: tempfile::TempDir,
}

impl Trial {
    fn new() -> Trial {
        Trial::switched_at(Limits::default().segment_bytes)
    }

    fn switched_at(segment_bytes: u64) -> Trial {
        let dir = tempfile::tempdir().unwrap();
        let (d, sent) = make(dir.path());
        let logs = dir.path().join("logs");
        let today = now_ms() / DAY * DAY;
        let clock = Arc::new(At(AtomicI64::new(today - 5 * DAY + 10 * 3_600_000)));
        let redactor = Redactor::new();
        d.logs.read_with(logs.clone(), redactor.clone());
        let log = Log::open(Options {
            clock: clock.clone(),
            sweep: Sweep::Off,
            redactor,
            limits: Limits {
                segment_bytes,
                ..Limits::default()
            },
            ..Options::new(logs)
        });
        Trial {
            d,
            sent,
            log,
            clock,
            asked: 0,
            dir,
        }
    }

    /// Writes a line, a second after the one before.
    fn write(&self, level: Level, text: &str) {
        self.clock.add(1000);
        self.log.write(level, "hub_client", text);
    }

    fn write_numbers(&self, from: usize, to: usize) {
        for i in from..to {
            self.write(Level::Info, &i.to_string());
        }
    }

    /// The Gasho server asks for a page (200 lines, unless `q` says another number); the id of what it asked.
    fn send(&mut self, mut q: Value) -> String {
        self.asked += 1;
        let id = format!("r{}", self.asked);
        q["type"] = "log.get".into();
        q["requestId"] = id.as_str().into();
        if q.get("limit").is_none() {
            q["limit"] = 200.into();
        }
        self.d.on_hub_message(serde_json::from_value(q).unwrap());
        id
    }

    /// Has the thread that reads read nothing more until what this gives is dropped.
    fn hold(&self) -> mpsc::Sender<()> {
        let (held, hold) = mpsc::channel::<()>();
        let (begins, begun) = mpsc::channel();
        assert!(self.d.logs.pages().unwrap().ask(Query::default(), move |_| {
            begins.send(()).unwrap();
            let _ = hold.recv();
        }));
        begun.recv_timeout(WAIT).unwrap();
        held
    }

    async fn page(&mut self) -> String {
        next_page(&mut self.sent).await
    }

    async fn ask(&mut self, q: Value) -> Value {
        let id = self.send(q);
        let page: Value = serde_json::from_str(&self.page().await).unwrap();
        assert_eq!(page["requestId"], id);
        page
    }

    /// The texts of the whole log, `limit` lines a page; `between` is done after each page, with how many there were.
    async fn all(&mut self, limit: usize, between: impl Fn(&Trial, usize)) -> Vec<String> {
        let (mut all, mut q, mut pages) = (Vec::new(), json!({ "limit": limit }), 0);
        loop {
            let page = self.ask(q.clone()).await;
            assert!(page["lines"].as_array().unwrap().len() <= limit);
            all.extend(texts(&page));
            pages += 1;
            between(self, pages);
            match page.get("cursor") {
                Some(next) => q["cursor"] = next.clone(),
                None => return all,
            }
        }
    }

    /// Compresses every segment but the one that is written. The programs that other tests start meanwhile have the locks of
    /// this process for a moment, until they run: then it is done again.
    fn sweep(&self) {
        let until = Instant::now() + WAIT;
        loop {
            let swept = self.log.sweep_now();
            let busy = swept
                .as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock);
            assert!(swept.is_ok() || busy, "{swept:?}");
            let files = self.files();
            if !busy && files.iter().filter(|f| f.ends_with(".jsonl")).count() == 1 {
                return;
            }
            assert!(Instant::now() < until, "{swept:?} {files:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The names of the files of the log, sorted.
    fn files(&self) -> Vec<String> {
        let all = std::fs::read_dir(self.dir.path().join("logs")).unwrap();
        let mut all: Vec<String> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| !n.starts_with('.'))
            .collect();
        all.sort();
        all
    }
}

/// The next log.page, as it was sent.
async fn next_page(sent: &mut UnboundedReceiver<String>) -> String {
    let found = async {
        loop {
            let m = sent.recv().await.unwrap();
            if m.starts_with(r#"{"type":"log.page""#) {
                return m;
            }
        }
    };
    tokio::time::timeout(WAIT, found).await.expect("no log.page")
}

/// What a gasho-daemon answers whose log is in `logs`, where it has written nothing.
async fn page_in(logs: &Path) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = make(dir.path());
    d.logs.read_with(logs.into(), Redactor::new());
    let ask = json!({ "type": "log.get", "requestId": "r1", "limit": 1 });
    d.on_hub_message(serde_json::from_value(ask).unwrap());
    serde_json::from_str(&next_page(&mut sent).await).unwrap()
}

fn texts(page: &Value) -> Vec<String> {
    let lines = page["lines"].as_array().unwrap();
    lines.iter().map(|l| l["text"].as_str().unwrap().to_string()).collect()
}

fn numbers_down_from(n: usize) -> Vec<String> {
    (0..n).rev().map(|i| i.to_string()).collect()
}

// 1.
#[tokio::test]
async fn a_page_has_as_many_of_the_newest_lines_as_are_asked_for_and_where_to_go_on() {
    let mut t = Trial::new();
    t.write_numbers(0, 5);
    let page = t.ask(json!({ "limit": 2 })).await;
    let at = t.clock.now_ms();
    assert_eq!(
        page["lines"],
        json!([
            { "at": at, "level": "info", "source": "hub_client", "text": "4" },
            { "at": at - 1000, "level": "info", "source": "hub_client", "text": "3" }
        ])
    );
    for none in ["skipped", "error", "reason"] {
        assert!(page.get(none).is_none(), "{page}");
    }
    let page = t.ask(json!({ "limit": 2, "cursor": page["cursor"] })).await;
    assert_eq!(texts(&page), ["2", "1"]);
    let page = t.ask(json!({ "limit": 2, "cursor": page["cursor"] })).await;
    assert_eq!(texts(&page), ["0"]);
    assert!(page.get("cursor").is_none(), "{page}");
}

// 2.
#[tokio::test]
async fn the_pages_go_on_through_what_was_compressed_of_the_day_before_without_a_gap_or_a_line_twice() {
    let mut t = Trial::switched_at(1000);
    t.write_numbers(0, 40);
    t.clock.add(DAY);
    t.write_numbers(40, 60);
    t.sweep();
    let files = t.files();
    let days: std::collections::BTreeSet<&str> = files.iter().map(|f| &f[..8]).collect();
    assert_eq!(days.len(), 2, "{files:?}");
    let first = days.first().unwrap();
    assert!(
        files
            .iter()
            .filter(|f| f.starts_with(first))
            .all(|f| f.ends_with(".gz")),
        "{files:?}"
    );
    assert!(files.last().unwrap().ends_with(".jsonl"), "{files:?}");
    assert_eq!(t.all(7, |_, _| {}).await, numbers_down_from(60));
}

// 3.
#[tokio::test]
async fn the_lines_are_those_of_the_time_the_level_and_the_words_asked_for() {
    let mut t = Trial::new();
    t.write(Level::Info, "started");
    t.clock.add(DAY);
    t.write(Level::Warn, "Cannot connect");
    let second = t.clock.now_ms();
    t.clock.add(DAY);
    t.write(Level::Error, "no way");
    let third = t.clock.now_ms();
    for (q, want) in [
        (json!({}), &["no way", "Cannot connect", "started"][..]),
        (json!({ "level": "warn" }), &["no way", "Cannot connect"]),
        (json!({ "level": "error" }), &["no way"]),
        (json!({ "text": "cannot" }), &["Cannot connect"]),
        (json!({ "text": "HUB_" }), &["no way", "Cannot connect", "started"]),
        (json!({ "text": "nothing" }), &[]),
        (json!({ "since": second }), &["no way", "Cannot connect"]),
        (json!({ "until": third }), &["Cannot connect", "started"]),
        (json!({ "since": second, "until": third }), &["Cannot connect"]),
        (json!({ "since": second, "until": third, "level": "error" }), &[]),
    ] {
        let page = t.ask(q.clone()).await;
        assert_eq!(texts(&page), want, "{q}");
        assert!(page.get("cursor").is_none(), "{page}");
    }
}

// 4.
#[tokio::test]
async fn the_pages_go_on_while_the_log_is_written_switched_and_compressed() {
    let mut t = Trial::switched_at(1000);
    t.write_numbers(0, 40);
    let before = t.files();
    let between = |t: &Trial, pages: usize| {
        if pages < 4 {
            t.write_numbers(100 * pages, 100 * pages + 20);
            t.sweep();
        }
    };
    assert_eq!(t.all(6, between).await, numbers_down_from(40));
    let after = t.files();
    assert!(after.len() > before.len());
    assert!(before.iter().all(|f| !after.contains(f)), "{before:?} {after:?}");
}

// 5: the Gasho server takes 16 MiB, and so does gasho-daemon (hub_client.rs). A control character is six as JSON.
#[tokio::test]
async fn an_answer_is_far_smaller_than_a_message_may_be_whatever_is_in_the_log() {
    let mut t = Trial::new();
    for _ in 0..40 {
        t.write(Level::Info, &"\u{1}".repeat(8000));
    }
    let (mut q, mut lines) = (json!({ "limit": 1_000_000 }), 0);
    loop {
        t.send(q.clone());
        let said = t.page().await;
        assert!(said.len() < 512 << 10, "{}", said.len());
        let page: Value = serde_json::from_str(&said).unwrap();
        lines += page["lines"].as_array().unwrap().len();
        match page.get("cursor") {
            Some(next) => q["cursor"] = next.clone(),
            None => break,
        }
    }
    assert_eq!(lines, 40);

    t.write_numbers(0, 600);
    for (limit, want) in [(-1, 1), (0, 1), (500, 500), (501, 500)] {
        let page = t.ask(json!({ "limit": limit })).await;
        assert_eq!(page["lines"].as_array().unwrap().len(), want);
    }
}

fn assert_refused(page: &Value, reason: &str) {
    assert_eq!(page["reason"], reason, "{page}");
    assert_eq!(page["lines"], json!([]));
    assert!(page["error"].as_str().is_some_and(|e| !e.is_empty()), "{page}");
    assert!(page.get("cursor").is_none(), "{page}");
}

#[tokio::test]
async fn a_folder_that_is_not_there_yet_is_an_empty_page() {
    let dir = tempfile::tempdir().unwrap();
    let page = page_in(&dir.path().join("none")).await;
    assert_eq!(page, json!({ "type": "log.page", "requestId": "r1", "lines": [] }));
}

#[tokio::test]
async fn what_cannot_be_asked_for_is_refused() {
    let mut t = Trial::new();
    t.write(Level::Info, "one");
    for wrong in [
        json!({ "cursor": "elsewhere" }),
        json!({ "cursor": "/etc/20270102-000:5" }),
        json!({ "text": "x".repeat(201) }),
        json!({ "level": "loud" }),
    ] {
        assert_refused(&t.ask(wrong).await, "invalid");
    }
}

#[tokio::test]
async fn a_gasho_daemon_that_keeps_no_log_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = make(dir.path());
    let ask = json!({ "type": "log.get", "requestId": "r1", "limit": 1 });
    d.on_hub_message(serde_json::from_value(ask).unwrap());
    assert_refused(&last_of(&mut sent, "log.page"), "off");
}

#[cfg(unix)]
#[tokio::test]
async fn a_log_that_cannot_be_read_is_told_of_without_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    std::fs::write(&logs, "a file where the folder would be").unwrap();
    let page = page_in(&logs).await;
    assert_refused(&page, "unreadable");
    let error = page["error"].as_str().unwrap();
    assert!(!error.contains(dir.path().to_str().unwrap()), "{error}");
}

#[tokio::test]
async fn past_eight_that_wait_one_is_refused_at_once_and_gasho_daemon_goes_on_meanwhile() {
    let mut t = Trial::new();
    t.write(Level::Info, "one");
    let held = t.hold();
    let ids: Vec<String> = (0..9).map(|_| t.send(json!({}))).collect();
    let refused: Value = serde_json::from_str(&t.page().await).unwrap();
    assert_eq!(refused["requestId"], ids[8]);
    assert_refused(&refused, "timeout");
    t.d.emit_capabilities();
    assert_eq!(last_of(&mut t.sent, "capabilities")["canReadLogs"], true);

    drop(held);
    let mut answered = Vec::new();
    for _ in 0..8 {
        let page: Value = serde_json::from_str(&t.page().await).unwrap();
        assert_eq!(texts(&page), ["one"]);
        answered.push(page["requestId"].as_str().unwrap().to_string());
    }
    answered.sort();
    assert_eq!(answered, ids[..8]);
}

// As the key of a connection that was added after the line.
#[tokio::test]
async fn a_secret_that_was_told_after_a_line_was_written_is_not_sent() {
    let mut t = Trial::new();
    t.write(Level::Info, "asked by contoso-7 again");
    t.log.redactor().add_secret("contoso-7");
    assert_eq!(texts(&t.ask(json!({})).await), ["asked by … again"]);
    // Nor is it told by what is found: who may ask could else find it out a letter at a time.
    for part in ["contoso-7", "by c", "7 again"] {
        assert!(texts(&t.ask(json!({ "text": part })).await).is_empty(), "{part}");
    }
    assert_eq!(texts(&t.ask(json!({ "text": "by … again" })).await).len(), 1);
}

// The Gasho server would take it for the answer to what it asks with the same number now.
#[tokio::test]
async fn a_page_is_not_sent_over_another_connection_than_the_one_it_was_asked_for_on() {
    let mut t = Trial::new();
    t.write(Level::Info, "one");
    let held = t.hold();
    t.send(json!({}));
    t.d.hub.set_connected_for_tests(None);
    t.d.hub.set_connected_for_tests(Some(Duration::ZERO));
    let id = t.send(json!({ "limit": 1 }));
    drop(held);
    // They are answered in turn.
    let page: Value = serde_json::from_str(&t.page().await).unwrap();
    assert_eq!(page["requestId"], id);
    assert_eq!(texts(&page), ["one"]);
}

#[tokio::test]
async fn what_came_over_the_connection_before_is_not_answered_over_this_one() {
    let mut t = Trial::new();
    t.write(Level::Info, "one");
    let before = t.d.hub.connection();
    t.d.hub.set_connected_for_tests(None);
    t.d.hub.set_connected_for_tests(Some(Duration::ZERO));
    // One that is read, and one that is refused.
    for rest in [json!({}), json!({ "cursor": "x" })] {
        let mut ask = json!({ "type": "log.get", "requestId": "before", "limit": 1 });
        ask.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        t.d.on_message_over(before, serde_json::from_value(ask).unwrap());
    }
    assert_eq!(texts(&t.ask(json!({})).await), ["one"]);
}
