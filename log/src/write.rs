// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Writes the log: each line at once, by the thread that logs it, to the segment this process has locked.
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

use crate::line::{Level, Line};
use crate::lock::{Locked, TryLock, is_at, try_lock, unlock};
use crate::redact::Redactor;
use crate::segment::{Key, Kind, list, open};
use crate::step::step;
use crate::sweep::{SweepReport, sweep};
use crate::time::{Clock, SystemClock, day_of, iso};

/// How long it waits before it tries again to open a segment, after one could not be opened or written; and how often
/// it looks whether its segment is still there.
const AGAIN_MS: i64 = 30_000;

/// How much a log keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// A segment of this size is full: the next line goes to another.
    pub segment_bytes: u64,
    /// A segment of a day before this many days ago is removed.
    pub keep_days: u32,
    /// Past this in all, the oldest compressed segments are removed.
    pub total_bytes: u64,
    /// A longer text is cut.
    pub line_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            segment_bytes: 10 << 20,
            keep_days: 30,
            total_bytes: 50 << 20,
            line_bytes: 8 << 10,
        }
    }
}

/// Where the lines go besides the files: `<time> <prefix> <text>`. With `all: false`, only the start, and what is a
/// warning or worse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mirror {
    None,
    Stdout { prefix: &'static str, all: bool },
    Stderr { prefix: &'static str, all: bool },
}

/// When the old segments are compressed and removed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sweep {
    /// In a thread of its own, when the log is opened and at each new segment. The thread starts no process.
    Thread,
    /// Only by `Log::sweep_now`.
    Off,
}

pub struct Options {
    /// A folder of this log alone.
    pub dir: PathBuf,
    pub limits: Limits,
    pub clock: Arc<dyn Clock>,
    pub mirror: Mirror,
    /// What is less than this is not written.
    pub min_level: Level,
    pub redactor: Redactor,
    pub sweep: Sweep,
}

impl Options {
    /// The log of a program in `dir`: of the system's clock, from `Info` on, without a mirror.
    pub fn new(dir: impl Into<PathBuf>) -> Options {
        Options {
            dir: dir.into(),
            limits: Limits::default(),
            clock: Arc::new(SystemClock),
            mirror: Mirror::None,
            min_level: Level::Info,
            redactor: Redactor::new(),
            sweep: Sweep::Thread,
        }
    }
}

/// A log. Its clones are the same one.
#[derive(Clone)]
pub struct Log(Arc<Inner>);

/// What a log asks of the system, for which a test has something else.
#[derive(Clone, Copy)]
struct Os {
    try_lock: TryLock,
    /// Writes some of the bytes, or all.
    write: fn(&File, &[u8]) -> io::Result<usize>,
}

const OS: Os = Os {
    try_lock,
    write: |mut file, bytes| file.write(bytes),
};

struct Inner {
    options: Options,
    os: Os,
    writer: Mutex<Writer>,
    /// The file `writer` writes to, for a panic that cannot have `writer`. Locked only to read or change it.
    spare: Mutex<Option<Arc<File>>>,
    dropped: AtomicU64,
    sweeper: Mutex<Sweeper>,
}

#[derive(Default)]
struct Writer {
    open: Option<Open>,
    /// When the last segment could not be opened.
    failed_at: Option<i64>,
    /// The lines not written since the last that was, and why.
    lost: u64,
    why: String,
}

/// The segment being written.
struct Open {
    key: Key,
    path: PathBuf,
    file: Arc<File>,
    size: u64,
    /// Whether it ends within a line.
    torn: bool,
    /// Since when nothing could be written to it.
    failed_at: Option<i64>,
    /// When it was last known to be at its path.
    seen_at: i64,
}

#[derive(Default)]
struct Sweeper {
    running: bool,
    /// Asked for while it ran.
    again: bool,
}

/// Whether AGAIN_MS have gone by since `then`, or the clock went back.
fn is_time(then: i64, now: i64) -> bool {
    !(then..then.saturating_add(AGAIN_MS)).contains(&now)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Log {
    /// Opens the log. Never fails: while the folder cannot be written, the lines are dropped and counted, and it is
    /// tried again every 30 seconds.
    pub fn open(options: Options) -> Log {
        Log::open_with(options, OS)
    }

    fn open_with(options: Options, os: Os) -> Log {
        let log = Log(Arc::new(Inner {
            options,
            os,
            writer: Mutex::default(),
            spare: Mutex::default(),
            dropped: AtomicU64::new(0),
            sweeper: Mutex::default(),
        }));
        let now = log.0.options.clock.now_ms();
        let _ = log.0.ready(&mut lock(&log.0.writer), now);
        log.0.sweep_soon();
        log
    }

    /// Writes a line, without its secrets. `from` is the part of the program that says it, written as it is.
    pub fn write(&self, level: Level, from: &str, text: &str) {
        self.log(level, from, text, None, false);
    }

    /// Writes `text` to the files, and shows `shown` on the mirror in its place: for a line with a part that is not to be
    /// kept, as what was said in a conversation, whose secrets cannot be told.
    pub fn write_as(&self, level: Level, from: &str, text: &str, shown: &str) {
        self.log(level, from, text, Some(shown), false);
    }

    /// Writes the line of the start of the program, with its version: a mirror shows it even with `all: false`.
    pub fn start(&self, text: &str) {
        self.log(Level::Info, "start", text, None, true);
    }

    /// Shows a line on the mirror as `write` does, and writes none to the files: for one that came from outside whole, as
    /// a plugin's output.
    pub fn only_mirror(&self, level: Level, text: &str) {
        let of = &self.0.options;
        if level <= of.min_level {
            self.0.show(of.clock.now_ms(), level, &of.redactor.redact(text), false);
        }
    }

    fn log(&self, level: Level, from: &str, text: &str, shown: Option<&str>, always: bool) {
        let of = &self.0.options;
        if level > of.min_level {
            return;
        }
        let now = of.clock.now_ms();
        let text = of.redactor.redact(text);
        let shown = shown.map_or_else(|| text.clone(), |s| of.redactor.redact(s));
        self.0.show(now, level, &shown, always);
        let mut writer = lock(&self.0.writer);
        let (switched, lost) = self.0.put(&mut writer, now, level, from, &text);
        drop(writer);
        if let Some(e) = lost {
            let why = format!("the log in {} cannot be written: {e}", of.dir.display());
            self.0.show(now, Level::Warn, &why, true);
        }
        if switched {
            self.0.sweep_soon();
        }
    }

    /// What hides the secrets of this log: what is added to it is hidden from then on.
    pub fn redactor(&self) -> &Redactor {
        &self.0.options.redactor
    }

    pub fn dir(&self) -> &Path {
        &self.0.options.dir
    }

    /// How many lines could not be written to the files.
    pub fn dropped(&self) -> u64 {
        self.0.dropped.load(Ordering::Relaxed)
    }

    /// Compresses and removes the old segments now, in this thread. `WouldBlock` while another does.
    pub fn sweep_now(&self) -> io::Result<SweepReport> {
        self.0.sweep()
    }

    /// Writes the line of a panic. It waits for nothing: the thread that panicked may hold what it would wait for, and
    /// the program goes on to its other hooks, or ends, after it.
    pub(crate) fn panicked(&self, place: &str, why: &str) {
        let of = &self.0.options;
        let now = of.clock.now_ms();
        let text = match of.redactor.redact_at_once(why) {
            Some(why) => format!("panicked at {place}: {why}"),
            None => format!("panicked at {place}"),
        };
        let writer = match self.0.writer.try_lock() {
            Ok(writer) => Some(writer),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        if let Some(mut writer) = writer {
            self.0.put(&mut writer, now, Level::Error, "panic", &text);
            return;
        }
        // Another thread may be changing it, which it does at once.
        let spare = (0..1000).find_map(|_| match self.0.spare.try_lock() {
            Ok(file) => Some(file.clone()),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner().clone()),
            Err(TryLockError::WouldBlock) => {
                std::hint::spin_loop();
                None
            }
        });
        step("spared");
        if let Some(Some(file)) = spare {
            // Whoever holds the writer may have left half a line.
            let line = self.0.line(now, Level::Error, "panic", &text);
            let _ = (&*file).write_all(format!("\n{line}\n").as_bytes());
        }
    }

    /// Keeps the writer from being had, as while a line is written.
    #[cfg(test)]
    pub(crate) fn hold(&self) -> impl Sized + '_ {
        lock(&self.0.writer)
    }

    /// What the thread of the sweep does, in this one.
    #[cfg(test)]
    pub(crate) fn sweep_as_its_thread_does(&self) {
        assert!(self.0.is_to_start());
        self.0.sweep_until_done();
    }

    /// Asks for a sweep as a switch does; whether its thread has to be started.
    #[cfg(test)]
    pub(crate) fn ask_for_a_sweep(&self) -> bool {
        self.0.is_to_start()
    }
}

impl Inner {
    fn show(&self, now: i64, level: Level, text: &str, always: bool) {
        let (Mirror::Stdout { prefix, all } | Mirror::Stderr { prefix, all }) = self.options.mirror else {
            return;
        };
        if !(all || always || level <= Level::Warn) {
            return;
        }
        let line = format!("{} {prefix} {text}\n", iso(now));
        // Not println!, which panics when it cannot be written.
        let _ = match self.options.mirror {
            Mirror::Stderr { .. } => io::stderr().write_all(line.as_bytes()),
            _ => io::stdout().write_all(line.as_bytes()),
        };
    }

    /// The line as a file holds it, with a text that is too long cut.
    fn line(&self, now: i64, level: Level, from: &str, text: &str) -> String {
        let max = self.options.limits.line_bytes;
        let text = if text.len() > max {
            let end = (0..=max).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0);
            format!("{}…(+{} bytes)", &text[..end], text.len() - end)
        } else {
            text.to_string()
        };
        Line {
            at: iso(now),
            level,
            from: from.into(),
            text,
        }
        .to_json()
    }

    /// Writes a line, or drops and counts it. Gives whether there is a new segment, and why the line was dropped, if it
    /// is the first since one was written.
    fn put(&self, w: &mut Writer, now: i64, level: Level, from: &str, text: &str) -> (bool, Option<io::Error>) {
        let line = self.line(now, level, from, text);
        let (switched, done) = match self.ready(w, now) {
            Ok(switched) => (switched, self.append(w, now, &line)),
            Err(e) => (false, Err(e)),
        };
        let Err(e) = done else {
            return (switched, None);
        };
        self.dropped.fetch_add(1, Ordering::Relaxed);
        w.lost += 1;
        w.why = e.to_string();
        (switched, (w.lost == 1).then_some(e))
    }

    fn append(&self, w: &mut Writer, now: i64, line: &str) -> io::Result<()> {
        let Some(open) = &mut w.open else {
            return Err(io::ErrorKind::NotFound.into());
        };
        if w.lost > 0 {
            let lost = format!("{} lines were not written ({})", w.lost, w.why);
            open.add(self.os, now, &self.line(now, Level::Warn, "gasho_log", &lost))?;
            w.lost = 0;
        }
        open.add(self.os, now, line)
    }

    /// Makes sure that there is a segment to write a line of `now` to. Gives whether it is a new one.
    fn ready(&self, w: &mut Writer, now: i64) -> io::Result<bool> {
        if let Some(open) = &mut w.open {
            let full = day_of(now) > open.key.day || open.size >= self.options.limits.segment_bytes;
            let failing = open.failed_at.is_some_and(|t| is_time(t, now));
            if !full && !failing {
                if !is_time(open.seen_at, now) {
                    return Ok(false);
                }
                open.seen_at = now;
                if is_at(&open.file, &open.path) {
                    return Ok(false);
                }
            }
            // At once, so that the sweep can have it.
            unlock(&open.file);
            w.open = None;
            step("switching");
        } else if w.failed_at.is_some_and(|t| !is_time(t, now)) {
            return Err(io::Error::other(w.why.clone()));
        }
        let opened = self.open_segment(now);
        step("opened");
        let file = opened.as_ref().ok().map(|o| o.file.clone());
        let before = std::mem::replace(&mut *lock(&self.spare), file);
        drop(before);
        match opened {
            Ok(open) => {
                w.open = Some(open);
                w.failed_at = None;
                Ok(true)
            }
            Err(e) => {
                w.failed_at = Some(now);
                w.why = e.to_string();
                Err(e)
            }
        }
    }

    /// Goes on with the newest segment that no process writes, if it is of today and not full; else makes the next.
    fn open_segment(&self, now: i64) -> io::Result<Open> {
        let dir = &self.options.dir;
        make_dir(dir)?;
        let (all, alone) = list(dir)?;
        step("listed");
        if alone {
            narrow(dir);
        }
        // No segment is dated before another that is there, whatever the clock says: they are read in this order.
        let day = all.last().map_or(0, |s| s.key.day).max(day_of(now));
        for s in all.iter().rev().take_while(|s| s.key.day == day) {
            // Past one that is done, its lines would be read before older ones.
            if s.plain.is_none_or(|size| size >= self.options.limits.segment_bytes) {
                break;
            }
            let path = s.key.path(dir, Kind::Plain);
            let Ok(file) = open(File::options().read(true).append(true), &path) else {
                continue;
            };
            match (self.os.try_lock)(&file) {
                // Compressed since, by a sweep that had it: there is another file at its path, or none.
                Locked::Yes if is_at(&file, &path) => {
                    if let Ok(open) = Open::of(s.key, path, file, now) {
                        return Ok(open);
                    }
                }
                Locked::Unsupported => break,
                _ => {}
            }
        }
        let last = all.iter().rev().find(|s| s.key.day == day);
        let mut key = Key {
            day,
            number: last.map_or(0, |s| s.key.number + 1),
        };
        loop {
            let path = key.path(dir, Kind::Plain);
            match open(File::options().read(true).append(true).create_new(true), &path) {
                Ok(file) => {
                    step("made");
                    let mine = match (self.os.try_lock)(&file) {
                        Locked::Yes => is_at(&file, &path),
                        Locked::Busy => false,
                        Locked::Unsupported => true,
                    };
                    // Unless another process had this number in the meantime, and it was compressed already.
                    if mine && !key.path(dir, Kind::Gz).exists() {
                        return Open::of(key, path, file, now);
                    }
                    if mine {
                        let _ = fs::remove_file(&path);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            key.number += 1;
        }
    }

    fn sweep(&self) -> io::Result<SweepReport> {
        let of = &self.options;
        sweep(&of.dir, &of.limits, of.clock.now_ms(), self.os.try_lock)
    }

    /// Has the thread sweep; once more after it is done, when it is at it.
    fn sweep_soon(self: &Arc<Self>) {
        if self.options.sweep == Sweep::Off || !self.is_to_start() {
            return;
        }
        let me = self.clone();
        let thread = std::thread::Builder::new().name("gasho-log".into());
        if thread.spawn(move || me.sweep_until_done()).is_err() {
            lock(&self.sweeper).running = false;
        }
    }

    /// Whether the sweep that is asked for has to be started: one that runs is followed by it.
    fn is_to_start(&self) -> bool {
        let mut s = lock(&self.sweeper);
        s.again = s.running;
        !std::mem::replace(&mut s.running, true)
    }

    fn sweep_until_done(&self) {
        loop {
            // What fails is tried again at the next.
            let _ = self.sweep();
            step("swept");
            let mut s = lock(&self.sweeper);
            if !std::mem::take(&mut s.again) {
                s.running = false;
                return;
            }
        }
    }
}

impl Open {
    fn of(key: Key, path: PathBuf, file: File, now: i64) -> io::Result<Open> {
        let size = file.metadata()?.len();
        let mut last = *b"\n";
        if size > 0 {
            (&file).seek(SeekFrom::End(-1))?;
            (&file).read_exact(&mut last)?;
        }
        Ok(Open {
            key,
            path,
            file: Arc::new(file),
            size,
            torn: last != *b"\n",
            failed_at: None,
            seen_at: now,
        })
    }

    /// Writes a line at the end.
    fn add(&mut self, os: Os, now: i64, line: &str) -> io::Result<()> {
        let done = self.write(os, line);
        self.failed_at = done.as_ref().err().map(|_| self.failed_at.unwrap_or(now));
        done
    }

    /// In one write, if the system takes it whole.
    fn write(&mut self, os: Os, line: &str) -> io::Result<()> {
        let apart = if self.torn { "\n" } else { "" };
        let bytes = format!("{apart}{line}\n").into_bytes();
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            match (os.write)(&self.file, rest) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.size += n as u64;
                    rest = &rest[n..];
                    self.torn = !rest.is_empty();
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

fn make_dir(dir: &Path) -> io::Result<()> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)
}

/// Keeps others than the person's user out of the folder, which holds nothing but the log.
fn narrow(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(dir).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

static GLOBAL: OnceLock<Log> = OnceLock::new();

/// Makes `log` the program's own, for the rest of its life. False when it has one already.
pub fn set_global(log: Log) -> bool {
    GLOBAL.set(log).is_ok()
}

/// The program's own log, if `set_global` was called.
pub fn global() -> Option<&'static Log> {
    GLOBAL.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn options(dir: &Path) -> Options {
        Options {
            sweep: Sweep::Off,
            ..Options::new(dir)
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        list(dir).unwrap().0.iter().map(|s| s.key.to_string()).collect()
    }

    #[test]
    fn without_locks_each_log_makes_a_segment_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            let os = Os {
                try_lock: |_| Locked::Unsupported,
                ..OS
            };
            let log = Log::open_with(options(tmp.path()), os);
            log.start("x");
            assert_eq!(log.dropped(), 0);
        }
        assert_eq!(files(tmp.path()).len(), 3);
    }

    thread_local! {
        /// How many bytes the disk has room for.
        static ROOM: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    /// Writes what there is room for, as a disk that fills up does.
    fn write_in_room(file: &File, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(ROOM.get());
        if n == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
        ROOM.set(ROOM.get() - n);
        (OS.write)(file, &bytes[..n])
    }

    #[test]
    fn half_a_line_is_set_apart_from_the_next_once_the_same_file_has_room() {
        let tmp = tempfile::tempdir().unwrap();
        let os = Os {
            write: write_in_room,
            ..OS
        };
        let log = Log::open_with(options(tmp.path()), os);
        log.write(Level::Info, "x", "one");
        ROOM.set(10);
        log.write(Level::Info, "x", "two");
        log.write(Level::Info, "x", "three");
        assert_eq!((log.dropped(), ROOM.get()), (2, 0));
        ROOM.set(usize::MAX);
        log.write(Level::Info, "x", "four");
        log.write(Level::Info, "x", "five");
        assert_eq!(log.dropped(), 2);
        assert_eq!(files(tmp.path()).len(), 1);
        let path = lock(&log.0.writer).open.as_ref().unwrap().path.clone();
        let held = fs::read_to_string(path).unwrap();
        let held: Vec<&str> = held.lines().collect();
        assert_eq!(held.len(), 5, "{held:?}");
        assert_eq!(held[1].len(), 10);
        let text = |i: usize| Line::parse(held[i]).unwrap().text;
        assert!(text(2).starts_with("2 lines were not written ("), "{}", text(2));
        assert_eq!([text(0), text(3), text(4)], ["one", "four", "five"]);
    }

    #[test]
    fn a_segment_that_was_compressed_in_the_meantime_is_not_made_again() {
        let tmp = tempfile::tempdir().unwrap();
        let day = day_of(SystemClock.now_ms());
        // As if it was not there yet when the folder was read: a folder is no segment.
        fs::create_dir(tmp.path().join(format!("{day}-000.jsonl.gz"))).unwrap();
        let log = Log::open(options(tmp.path()));
        log.start("x");
        assert_eq!(log.dropped(), 0);
        assert!(!tmp.path().join(format!("{day}-000.jsonl")).exists());
        assert!(tmp.path().join(format!("{day}-001.jsonl")).exists());
    }
}
