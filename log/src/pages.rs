// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads pages of a log for others than who writes it, as for the screens (log.get of protocol.ts): in a thread of its own,
// so that the program waits neither for a slow disk nor for a segment that is unpacked. The thread starts no process.
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::read::{Page, Query, Reader};
use crate::redact::Redactor;

/// How many pages wait for the one that is read.
const WAITING: usize = 8;
/// How long the segment that was unpacked last is held for the next page: it may be 32 MiB.
const HELD: Duration = Duration::from_secs(60);

struct Ask {
    q: Query,
    then: Box<dyn FnOnce(io::Result<Page>) + Send>,
    place: Place,
}

/// A place among those that are read or wait, which is free again once this is dropped, whatever became of the page.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The pages of the log in a folder, one at a time, and with what is known to be secret by now hidden in them: neither what
/// is found nor how much a page holds tells it. A page during which another secret is told is read again.
pub struct Pages {
    dir: PathBuf,
    redactor: Redactor,
    /// What is asked goes to the thread so; None until there is one.
    thread: Mutex<Option<Sender<Ask>>>,
    /// How many are read or wait.
    asked: Arc<AtomicUsize>,
}

impl Pages {
    /// Starts nothing, and looks at nothing, until a page is asked for.
    pub fn new(dir: impl Into<PathBuf>, redactor: Redactor) -> Pages {
        Pages {
            dir: dir.into(),
            redactor,
            thread: Mutex::default(),
            asked: Arc::default(),
        }
    }

    /// Has a page read, and `then` called with it in the thread that reads, which goes on once that returns. A panic at
    /// either is of this page alone, and one while it is read is an Err; but only where a panic does not end the program, as
    /// it does in those that are built with panic = "abort". False, and `then` is dropped, when 8 wait already, or there can
    /// be no thread.
    pub fn ask(&self, q: Query, then: impl FnOnce(io::Result<Page>) + Send + 'static) -> bool {
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        // It grows here alone, under the lock.
        if self.asked.load(Ordering::SeqCst) > WAITING {
            return false;
        }
        if thread.is_none() {
            *thread = self.start().ok();
        }
        let Some(to) = &*thread else { return false };
        self.asked.fetch_add(1, Ordering::SeqCst);
        let place = Place(self.asked.clone());
        let then = Box::new(then);
        to.send(Ask { q, then, place }).is_ok()
    }

    fn start(&self) -> io::Result<Sender<Ask>> {
        let (to, from) = channel();
        let (dir, redactor) = (self.dir.clone(), self.redactor.clone());
        let thread = std::thread::Builder::new().name("gasho-log-read".into());
        thread.spawn(move || read(&dir, &redactor, &from))?;
        Ok(to)
    }
}

/// What the thread does, until the `Pages` is gone.
fn read(dir: &Path, redactor: &Redactor, from: &Receiver<Ask>) {
    let mut reader = Reader::new(dir);
    loop {
        let next = match from.recv_timeout(HELD) {
            Err(RecvTimeoutError::Timeout) => {
                // Lets go of what it holds.
                reader = Reader::new(dir);
                from.recv().ok()
            }
            next => next.ok(),
        };
        let Some(Ask { q, then, place }) = next else { return };
        let page = catch_unwind(AssertUnwindSafe(|| read_page(&mut reader, &q, redactor)));
        let page = page.unwrap_or_else(|_| {
            // What it was at may be half done.
            reader = Reader::new(dir);
            Err(io::Error::other("a panic while it was read"))
        });
        // Where it came from is told by the panic's hook.
        let _ = catch_unwind(AssertUnwindSafe(|| then(page)));
        drop(place);
    }
}

/// A page in which all is hidden that is known to be secret once it is read. It is read from the newest line to the oldest:
/// when a secret is told meanwhile, the lines before have it still, and it is read once more. When another is told then, it
/// is an Err, as it may go on so.
fn read_page(reader: &mut Reader, q: &Query, redactor: &Redactor) -> io::Result<Page> {
    for _ in 0..2 {
        let known = redactor.generation();
        let page = reader.page_without(q, redactor)?;
        if redactor.generation() == known {
            return Ok(page);
        }
    }
    Err(io::Error::other("a secret was told each time that it was read"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::{Dir, at, tempdir};
    use crate::{Level, Line, Log, Options, Sweep};

    fn written() -> (Dir, Pages) {
        let tmp = tempdir();
        let log = Log::open(Options {
            sweep: Sweep::Off,
            ..Options::new(tmp.path())
        });
        log.write(Level::Info, "x", "one");
        let pages = Pages::new(tmp.path(), Redactor::new());
        (tmp, pages)
    }

    /// How many lines a page has.
    fn read(pages: &Pages) -> io::Result<usize> {
        let (says, said) = channel();
        assert!(pages.ask(Query::default(), move |p| says.send(p).unwrap()));
        let page = said.recv_timeout(Duration::from_secs(60)).unwrap();
        page.map(|p| p.lines.len())
    }

    // Each more often than may wait: what is done counts no more, however it ended.
    #[test]
    fn a_page_that_cannot_be_read_for_a_panic_is_answered_and_the_next_is_read() {
        let (_tmp, pages) = written();
        for _ in 0..WAITING + 2 {
            // In the thread that reads, the next time that it does.
            assert!(pages.ask(Query::default(), |_| at("listing", || panic!(
                "a mistake in the program"
            ))));
            assert!(read(&pages).is_err());
            assert_eq!(read(&pages).unwrap(), 1);
        }
    }

    #[test]
    fn a_panic_of_who_is_answered_does_not_keep_the_next_page_from_being_read() {
        let (_tmp, pages) = written();
        for _ in 0..WAITING + 2 {
            assert!(pages.ask(Query::default(), |_| panic!("a mistake in the program")));
            assert_eq!(read(&pages).unwrap(), 1);
        }
    }
    /// Two segments of a line each: the newer, which is read first, has what is to become a secret.
    fn with_secrets_to_be() -> (Dir, Redactor, Pages) {
        let tmp = tempdir();
        for (name, text) in [
            ("20270101-000", "older"),
            ("20270102-000", "asked by contoso-7 and contoso-8"),
        ] {
            let line = Line {
                at: "2027-01-02T00:00:00.000Z".into(),
                level: Level::Info,
                from: "x".into(),
                text: text.into(),
            };
            std::fs::write(tmp.path().join(name.to_string() + ".jsonl"), line.to_json() + "\n").unwrap();
        }
        let redactor = Redactor::new();
        let pages = Pages::new(tmp.path(), redactor.clone());
        (tmp, redactor, pages)
    }

    /// The next times that the two are read, one of `told` is told each time, after the newer was read and before the older.
    fn tell_while_they_are_read(pages: &Pages, redactor: &Redactor, told: &[&'static str]) {
        let (redactor, told) = (redactor.clone(), told.to_vec());
        assert!(pages.ask(Query::default(), move |_| {
            for secret in told {
                let redactor = redactor.clone();
                at("looked", || {});
                at("looked", move || redactor.add_secret(secret));
            }
        }));
    }

    fn texts(pages: &Pages, contains: Option<&str>) -> io::Result<Vec<String>> {
        let (says, said) = channel();
        let q = Query {
            contains: contains.map(Into::into),
            ..Query::default()
        };
        assert!(pages.ask(q, move |p| says.send(p).unwrap()));
        let page = said.recv_timeout(Duration::from_secs(60)).unwrap();
        page.map(|p| p.lines.into_iter().map(|l| l.text).collect())
    }

    #[test]
    fn a_page_during_which_a_secret_is_told_is_read_again_without_it() {
        let (_tmp, redactor, pages) = with_secrets_to_be();
        tell_while_they_are_read(&pages, &redactor, &["contoso-7"]);
        assert_eq!(texts(&pages, None).unwrap(), ["asked by … and contoso-8", "older"]);
        // What was found before it was told is not found any more.
        tell_while_they_are_read(&pages, &redactor, &["contoso-8"]);
        assert_eq!(texts(&pages, Some("contoso-8")).unwrap(), [""; 0]);
    }

    #[test]
    fn a_page_during_each_reading_of_which_a_secret_is_told_is_not_given() {
        let (_tmp, redactor, pages) = with_secrets_to_be();
        tell_while_they_are_read(&pages, &redactor, &["contoso-7", "contoso-8"]);
        assert!(texts(&pages, None).is_err());
        assert_eq!(texts(&pages, None).unwrap(), ["asked by … and …", "older"]);
    }

    // As gasho-daemon does when it reads its accounts again.
    #[test]
    fn a_secret_that_is_told_again_keeps_no_page_from_being_given() {
        let (_tmp, redactor, pages) = with_secrets_to_be();
        redactor.add_secret("contoso-7");
        tell_while_they_are_read(&pages, &redactor, &["contoso-7", "contoso-7"]);
        assert_eq!(texts(&pages, None).unwrap(), ["asked by … and contoso-8", "older"]);
    }
}
