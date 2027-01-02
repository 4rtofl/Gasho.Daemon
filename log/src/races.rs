// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What another process or another thread does at the worst moment, played in one thread in a set order (step.rs): no line
// that was written may be lost by it.
use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use crate::lock::{Locked, try_lock};
use crate::step::{at, forget, tempdir};
use crate::sweep::sweep;
use crate::time::{day_of, iso};
use crate::{Clock, Level, Limits, Line, Log, Options, Query, Reader, Sweep, SweepReport, SystemClock};

/// 2027-01-02T03:04:05.678Z
const NOW: i64 = 1_798_859_045_678;
const DAY: i64 = 86_400_000;

/// A clock that stands still until it is moved, and counts how often it is asked.
struct At(AtomicI64, AtomicUsize);

impl At {
    fn now() -> Arc<At> {
        Arc::new(At(AtomicI64::new(NOW), AtomicUsize::new(0)))
    }
    fn add(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for At {
    fn now_ms(&self) -> i64 {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.load(Ordering::SeqCst)
    }
}

fn open(dir: &Path, clock: &Arc<At>) -> Log {
    Log::open(Options {
        clock: clock.clone(),
        sweep: Sweep::Off,
        ..Options::new(dir)
    })
}

/// Sweeps as another process does.
fn swept(dir: &Path) -> io::Result<SweepReport> {
    sweep(dir, &Limits::default(), NOW, try_lock)
}

/// Every line in the folder, the oldest first.
fn held(dir: &Path) -> Vec<String> {
    let q = Query {
        limit: usize::MAX,
        ..Query::default()
    };
    let page = Reader::new(dir).page(&q).unwrap();
    page.lines.into_iter().rev().map(|l| l.text).collect()
}

fn names(dir: &Path) -> Vec<String> {
    let all = std::fs::read_dir(dir).unwrap();
    let mut all: Vec<_> = all.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    // Without the gates.
    all.retain(|n| !n.starts_with('.'));
    all.sort();
    all
}

/// Ends what runs there and then, as when the process is killed: what it has open is closed, and it does nothing more.
fn killed() {
    resume_unwind(Box::new("killed"));
}

fn is_killed<T>(f: impl FnOnce() -> T) -> bool {
    catch_unwind(AssertUnwindSafe(f)).is_err()
}

// A reads the folder, and B then uses the number that A is about to use; what B wrote is compressed; and A is killed
// right after it made its file, before it can see that.
#[test]
fn a_number_that_another_used_meanwhile_does_not_cost_what_was_written_under_it() {
    let tmp = tempdir();
    let clock = At::now();
    let written = Rc::new(Cell::new(false));
    at("listed", {
        let (dir, clock, written) = (tmp.path().to_path_buf(), clock.clone(), written.clone());
        move || {
            let b = open(&dir, &clock);
            b.write(Level::Info, "b", "kept");
            written.set(b.dropped() == 0);
            drop(b);
            let _ = swept(&dir);
            at("made", killed);
        }
    });
    assert!(is_killed(|| open(tmp.path(), &clock)));
    assert_eq!(forget(), 0);
    let want = || {
        if written.get() { vec!["kept"] } else { vec![] }
    };
    assert_eq!(held(tmp.path()), want());
    swept(tmp.path()).unwrap();
    assert_eq!(held(tmp.path()), want());
    let c = open(tmp.path(), &clock);
    c.write(Level::Info, "c", "after");
    assert_eq!(c.dropped(), 0);
    assert_eq!(held(tmp.path()).last().unwrap(), "after");
}

#[test]
fn an_empty_segment_beside_its_compressed_one_goes_and_not_the_other() {
    let tmp = tempdir();
    let clock = At::now();
    open(tmp.path(), &clock).write(Level::Info, "x", "kept");
    assert_eq!(swept(tmp.path()).unwrap().sealed, 1);
    std::fs::write(tmp.path().join("20270102-000.jsonl"), "").unwrap();
    assert_eq!(held(tmp.path()), ["kept"]);
    swept(tmp.path()).unwrap();
    assert_eq!(held(tmp.path()), ["kept"]);
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl.gz"]);
}

// What is written to it would be all that is left of the two, once it is compressed.
#[test]
fn a_segment_that_has_a_compressed_one_beside_it_is_not_gone_on_with() {
    for beside in ["", "half a line"] {
        let tmp = tempdir();
        let clock = At::now();
        open(tmp.path(), &clock).write(Level::Info, "x", "kept");
        assert_eq!(swept(tmp.path()).unwrap().sealed, 1);
        let gz = std::fs::read(tmp.path().join("20270102-000.jsonl.gz")).unwrap();
        std::fs::write(tmp.path().join("20270102-000.jsonl"), beside).unwrap();
        let log = open(tmp.path(), &clock);
        log.write(Level::Info, "x", "after");
        assert_eq!(
            names(tmp.path()),
            ["20270102-000.jsonl", "20270102-000.jsonl.gz", "20270102-001.jsonl"]
        );
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("20270102-000.jsonl")).unwrap(),
            beside
        );
        assert_eq!(std::fs::read(tmp.path().join("20270102-000.jsonl.gz")).unwrap(), gz);
        if beside.is_empty() {
            swept(tmp.path()).unwrap();
            assert_eq!(held(tmp.path()), ["kept", "after"]);
        }
    }
}

#[test]
fn a_sweep_right_after_a_segment_is_made_does_not_take_it_from_the_one_that_makes_it() {
    let tmp = tempdir();
    let clock = At::now();
    let dir = tmp.path().to_path_buf();
    at("made", move || drop(swept(&dir)));
    let log = open(tmp.path(), &clock);
    log.write(Level::Info, "x", "kept");
    assert_eq!((forget(), log.dropped()), (0, 0));
    swept(tmp.path()).unwrap();
    assert_eq!(held(tmp.path()), ["kept"]);
}

// The writer switches to the next day's segment, another thread panics meanwhile, and another process compresses the one
// before and is about to remove it.
#[test]
fn a_panic_during_a_switch_is_not_lost_to_a_sweep() {
    for place in ["switching", "opened"] {
        let tmp = tempdir();
        let clock = At::now();
        let log = open(tmp.path(), &clock);
        log.write(Level::Info, "x", "one");
        clock.add(DAY);
        let (dir, panics) = (tmp.path().to_path_buf(), log.clone());
        at(place, move || {
            let told = Rc::new(Cell::new(false));
            at("packed", {
                let (panics, told) = (panics.clone(), told.clone());
                move || {
                    panics.panicked("here", "why");
                    told.set(true);
                }
            });
            let _ = swept(&dir);
            if !told.get() {
                forget();
                panics.panicked("here", "why");
            }
        });
        log.write(Level::Info, "x", "two");
        assert_eq!((forget(), log.dropped()), (0, 0), "{place}");
        drop(log);
        for _ in 0..2 {
            assert_eq!(held(tmp.path()), ["one", "panicked at here: why", "two"], "{place}");
            swept(tmp.path()).unwrap();
        }
    }
}

// The thread that panics has found the file, and before it writes to it the writer switches, and what it left is swept.
#[test]
fn a_panic_that_found_its_file_before_a_switch_is_not_lost_to_a_sweep() {
    let tmp = tempdir();
    let clock = At::now();
    let log: &'static Log = Box::leak(Box::new(open(tmp.path(), &clock)));
    log.write(Level::Info, "x", "one");
    let writes = Rc::new(RefCell::new(Some(log.hold())));
    at("spared", {
        let (dir, clock, writes) = (tmp.path().to_path_buf(), clock.clone(), writes.clone());
        move || {
            drop(writes.take());
            clock.add(DAY);
            log.write(Level::Info, "x", "two");
            let _ = swept(&dir);
        }
    });
    log.panicked("here", "why");
    assert_eq!((forget(), log.dropped()), (0, 0));
    for _ in 0..2 {
        assert_eq!(held(tmp.path()), ["one", "panicked at here: why", "two"]);
        swept(tmp.path()).unwrap();
    }
}

// Only what is there already may be needed: the thread that panicked may hold what anything else waits for.
#[test]
fn a_panic_switches_nothing_and_asks_no_clock_of_the_program() {
    let tmp = tempdir();
    let clock = At::now();
    let log = open(tmp.path(), &clock);
    log.write(Level::Info, "x", "one");
    clock.add(DAY);
    let asked = clock.1.load(Ordering::SeqCst);
    log.panicked("here", "why");
    assert_eq!(clock.1.load(Ordering::SeqCst), asked);
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl"]);
    assert_eq!(held(tmp.path()), ["one", "panicked at here: why"]);
    // The next line switches as ever.
    log.write(Level::Info, "x", "two");
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl", "20270103-000.jsonl"]);
}

// A reader has read a segment's name, and before it looks at the file the segment is compressed.
#[test]
fn a_reader_does_not_pass_over_a_segment_that_is_compressed_while_it_lists_them() {
    // At the first time that it gets to the segment's name, and at the second, if it reads the folder again.
    for before in [0, 1] {
        let tmp = tempdir();
        let clock = At::now();
        open(tmp.path(), &clock).write(Level::Info, "x", "one");
        for _ in 0..before {
            at("listing", || {});
        }
        let dir = tmp.path().to_path_buf();
        at("listing", move || assert_eq!(swept(&dir).unwrap().sealed, 1));
        assert_eq!(held(tmp.path()), ["one"], "{before}");
        forget();
    }
}

#[test]
fn a_sweep_killed_on_the_way_loses_nothing_and_the_next_puts_it_right() {
    for place in ["packed", "published"] {
        let tmp = tempdir();
        open(tmp.path(), &At::now()).write(Level::Info, "x", "one");
        at(place, killed);
        assert!(is_killed(|| swept(tmp.path())), "{place}");
        assert_eq!(held(tmp.path()), ["one"], "{place}");
        swept(tmp.path()).unwrap();
        assert_eq!(held(tmp.path()), ["one"], "{place}");
        assert_eq!(names(tmp.path()), ["20270102-000.jsonl.gz"], "{place}");
    }
}

// Each takes the segment to be left over, and the other to have ended.
#[test]
fn without_locks_a_sweep_does_not_publish_what_another_has_half_compressed() {
    let tmp = tempdir();
    let now = SystemClock.now_ms();
    let line = Line {
        at: iso(now),
        level: Level::Info,
        from: "x".into(),
        text: "one".into(),
    };
    let path = tmp.path().join(format!("{}-000.jsonl", day_of(now)));
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(format!("{}\n", line.to_json()).as_bytes()).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(49 * 3600))
        .unwrap();
    drop(file);
    let without_locks = |dir: &Path, now: i64| sweep(dir, &Limits::default(), now, |_| Ok(Locked::Unsupported));
    let dir = tmp.path().to_path_buf();
    at("packed", move || {
        at("packing", killed);
        assert!(is_killed(|| without_locks(&dir, now)));
    });
    assert_eq!(without_locks(tmp.path(), now).unwrap().sealed, 1);
    assert_eq!((forget(), held(tmp.path())), (0, vec!["one".to_string()]));
    // What the killed one left goes once it is as old.
    assert_eq!(names(tmp.path()).len(), 2);
    without_locks(tmp.path(), now + 3 * DAY).unwrap();
    assert_eq!(names(tmp.path()).len(), 1);
    assert_eq!(held(tmp.path()), ["one"]);
}

// The second time, all that is seen of a segment is what a sweep has half compressed.
#[test]
fn a_reader_goes_by_what_it_saw_of_a_segment_at_either_time() {
    let [tmp, other] = [tempdir(), tempdir()];
    for dir in [&tmp, &other] {
        open(dir.path(), &At::now()).write(Level::Info, "x", "one");
    }
    swept(other.path()).unwrap();
    at("packing", killed);
    assert!(is_killed(|| swept(tmp.path())));
    assert_eq!(names(tmp.path()).len(), 2);
    // Each time there are two names, and then the other sweep is done.
    for _ in 0..2 {
        at("listing", || {});
    }
    let (from, to) = (other.path().to_path_buf(), tmp.path().to_path_buf());
    at("listing", move || {
        let gz = "20270102-000.jsonl.gz";
        std::fs::copy(from.join(gz), to.join(gz)).unwrap();
        std::fs::remove_file(to.join("20270102-000.jsonl")).unwrap();
    });
    assert_eq!(held(tmp.path()), ["one"]);
    assert_eq!(forget(), 0);
}

// Between fork and exec, a child has what this process has open and every lock as another thread left it.
#[cfg(unix)]
#[allow(unsafe_code)]
#[test]
fn a_child_that_was_forked_writes_nothing_and_waits_for_nothing() {
    use std::time::Instant;
    unsafe extern "C" {
        fn fork() -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
        fn _exit(code: i32) -> !;
    }
    const WNOHANG: i32 = 1;
    let tmp = tempfile::tempdir().unwrap();
    let clock = At::now();
    let log = open(tmp.path(), &clock);
    log.write(Level::Info, "x", "one");
    let writes = log.hold();
    let alone = crate::step::alone();
    // SAFETY: the child calls only what must return at once, and ends.
    let child = unsafe { fork() };
    if child == 0 {
        log.write(Level::Info, "x", "of the child");
        log.only_mirror(Level::Info, "of the child");
        log.panicked("here", "of the child");
        // SAFETY: it ends the child, with nothing of this process run.
        unsafe { _exit(7) };
    }
    // With -1, what follows would be for every process there is.
    assert!(child > 0, "no child was made: {}", io::Error::last_os_error());
    drop(writes);
    let until = Instant::now() + Duration::from_secs(20);
    let mut status = 0;
    loop {
        // SAFETY: a child of this process, and a status to write to.
        let ended = unsafe { waitpid(child, &mut status, WNOHANG) };
        if ended == child {
            break;
        }
        // Else nothing says that the number is still the child's.
        assert!(
            ended == 0,
            "the child cannot be waited for: {}",
            io::Error::last_os_error()
        );
        if Instant::now() > until {
            // SAFETY: the same child, which has just been told to run and was not waited for.
            unsafe {
                kill(child, 9);
                waitpid(child, &mut status, 0);
            }
            panic!("the child waits for what nothing lets go of");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(alone);
    assert_eq!(status >> 8, 7);
    // The segment is still this log's: another makes its own.
    open(tmp.path(), &clock).write(Level::Info, "y", "two");
    assert_eq!(names(tmp.path()), ["20270102-000.jsonl", "20270102-001.jsonl"]);
    log.write(Level::Info, "x", "three");
    assert_eq!(held(tmp.path()), ["one", "three", "two"]);
}

#[test]
fn a_sweep_asked_for_while_one_runs_is_run_after_it() {
    let tmp = tempdir();
    let log = open(tmp.path(), &At::now());
    std::fs::write(tmp.path().join("20270101-000.jsonl"), "\n").unwrap();
    let (dir, asks) = (tmp.path().to_path_buf(), log.clone());
    at("swept", move || {
        assert_eq!(names(&dir)[0], "20270101-000.jsonl.gz");
        let mut left = std::fs::File::create(dir.join("20270101-001.jsonl")).unwrap();
        left.write_all(b"\n").unwrap();
        drop(left);
        assert!(!asks.ask_for_a_sweep());
    });
    log.sweep_as_its_thread_does();
    assert_eq!(forget(), 0);
    assert_eq!(
        names(tmp.path()),
        ["20270101-000.jsonl.gz", "20270101-001.jsonl.gz", "20270102-000.jsonl"]
    );
}

/// Has `does` work on a log's folder with the segment `name`, which at `place`, after it was seen to be a file, becomes a
/// link to what is elsewhere, and then a named pipe, which who opens or reads it may wait for for ever.
#[cfg(unix)]
#[allow(unsafe_code)]
fn with_another_in_its_place(place: &'static str, name: &'static str, does: fn(&Path)) {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let bytes = |text: &str| {
        let line = Line {
            at: iso(NOW),
            level: Level::Info,
            from: "x".into(),
            text: text.into(),
        };
        let line = line.to_json() + "\n";
        if !name.ends_with(".gz") {
            return line.into_bytes();
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(line.as_bytes()).unwrap();
        gz.finish().unwrap()
    };
    for pipe in [false, true] {
        let (tmp, other) = (tempdir(), tempfile::tempdir().unwrap());
        let [elsewhere, new] = ["elsewhere", "new"].map(|n| other.path().join(n));
        std::fs::write(&elsewhere, bytes("elsewhere")).unwrap();
        if pipe {
            let c = std::ffi::CString::new(new.as_os_str().as_bytes()).unwrap();
            // SAFETY: a text that ends with a NUL.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        } else {
            symlink(&elsewhere, &new).unwrap();
        }
        let dir = tmp.path().to_path_buf();
        let path = dir.join(name);
        std::fs::write(&path, bytes("one")).unwrap();
        let (says, said) = std::sync::mpsc::channel();
        // Not in this thread, for it may not come back.
        std::thread::spawn(move || {
            at(place, move || std::fs::rename(new, path).unwrap());
            does(&dir);
            let _ = says.send(forget());
        });
        let left = said.recv_timeout(Duration::from_secs(60));
        assert_eq!(left, Ok(0), "{name}, a pipe: {pipe}");
        assert_eq!(std::fs::read(&elsewhere).unwrap(), bytes("elsewhere"), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_reader_neither_follows_a_link_nor_waits_for_a_pipe_that_took_the_place_of_a_segment() {
    for name in ["20270102-000.jsonl", "20270102-000.jsonl.gz"] {
        with_another_in_its_place("looked", name, |dir| {
            let page = Reader::new(dir).page(&Query::default()).unwrap();
            assert_eq!((page.lines.len(), page.skipped), (0, 1));
        });
    }
}

#[cfg(unix)]
#[test]
fn a_sweep_does_not_compress_what_a_link_or_a_pipe_in_the_place_of_a_segment_leads_to() {
    with_another_in_its_place("looked", "20270102-000.jsonl", |dir| {
        assert!(swept(dir).is_err());
        assert_eq!(names(dir), ["20270102-000.jsonl"]);
    });
}

#[cfg(unix)]
#[test]
fn a_log_does_not_go_on_with_a_link_or_a_pipe_in_the_place_of_a_segment() {
    with_another_in_its_place("listed", "20270102-000.jsonl", |dir| {
        let log = open(dir, &At::now());
        log.write(Level::Info, "x", "after");
        assert_eq!(log.dropped(), 0);
        assert_eq!(held(dir), ["after"]);
    });
}
