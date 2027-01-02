// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads pages of a log for others than who writes it, as for the screens (log.get of protocol.ts): in a thread of its own,
// so that the program waits neither for a slow disk nor for a segment that is unpacked. The thread starts no process.
use std::io;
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

type Ask = (Query, Box<dyn FnOnce(io::Result<Page>) + Send>);

/// The pages of the log in a folder, one at a time, and with what is known to be secret by now hidden in them.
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

    /// Has a page read, and `then` called with it in the thread that reads, which goes on once that returns; it is not to
    /// panic. False, and `then` is dropped, when 8 wait already, or there can be no thread.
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
        to.send((q, Box::new(then))).is_ok()
    }

    fn start(&self) -> io::Result<Sender<Ask>> {
        let (to, from) = channel();
        let (dir, redactor, asked) = (self.dir.clone(), self.redactor.clone(), self.asked.clone());
        let thread = std::thread::Builder::new().name("gasho-log-read".into());
        thread.spawn(move || read(&dir, &redactor, &asked, &from))?;
        Ok(to)
    }
}

/// What the thread does, until the `Pages` is gone.
fn read(dir: &Path, redactor: &Redactor, asked: &AtomicUsize, from: &Receiver<Ask>) {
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
        let Some((q, then)) = next else { return };
        then(reader.page(&q).map(|page| hide(page, redactor)));
        asked.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Hides what became known as a secret after the lines were written.
fn hide(mut page: Page, redactor: &Redactor) -> Page {
    for line in &mut page.lines {
        line.from = redactor.redact(&line.from).into_owned();
        line.text = redactor.redact(&line.text).into_owned();
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::{Dir, at, tempdir};
    use crate::{Level, Log, Options, Sweep};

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
}
