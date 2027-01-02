// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Writes the log: each line at once, by the thread that logs it, to the segment this process has locked.
//
// Two paths may not wait, and need nothing but what is there already: a panic, whose thread may hold any lock of this
// (`panicked`), and a child that was forked, in which a lock may be held by a thread that is not there (`is_forked`).
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

use crate::folder::Folder;
use crate::line::{Level, Line};
use crate::lock::{Locked, TryLock, is_at, try_lock, wait};
use crate::redact::Redactor;
use crate::segment::{Key, Kind, NEW, Segment, create, list, open, open_gate};
use crate::step::step;
use crate::sweep::{SweepReport, sweep};
use crate::time::{Clock, SystemClock, day_of, iso};

/// How long it waits before it tries again to open a segment, after one could not be opened or written; and how often
/// it looks whether its segment is still there.
const AGAIN_MS: i64 = 30_000;
/// How many numbers it tries for a new segment: the first is free, unless something else than a segment has its name.
const NUMBERS: usize = 1000;

/// How much a log keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// A segment of this size is full: the next line goes to another. `Reader` unpacks 32 MiB of one at most, so this is to
    /// be less.
    pub segment_bytes: u64,
    /// A segment of a day before this many days ago is removed.
    pub keep_days: u32,
    /// Past this in all, the oldest compressed segments are removed.
    pub total_bytes: u64,
    /// A longer text is cut. `Reader` passes over a line of more than half a MiB, so this is to be far less.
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
///
/// It is the process's that opened it: in a child that was forked and runs no other program, it does nothing.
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
    /// The process that opened it.
    pid: u32,
    writer: Mutex<Writer>,
    /// Locked only to look at the folder.
    folder: Mutex<Folder>,
    /// The file `writer` writes to, for a panic that cannot have `writer`. Locked only to read or change it. It has the
    /// next one before `writer` lets go of the one before: whoever has a file here has it locked (lock.rs).
    spare: Mutex<Option<Arc<File>>>,
    dropped: AtomicU64,
    sweeper: Mutex<Sweeper>,
}

#[derive(Default)]
struct Writer {
    /// While no other can be opened, the one that is done.
    open: Option<Open>,
    /// When the next segment could not be opened, if none was since.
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
    /// Since when nothing can be written to it, and why not.
    failed: Option<(i64, io::ErrorKind)>,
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
            pid: std::process::id(),
            writer: Mutex::default(),
            folder: Mutex::default(),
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
        if level <= of.min_level && !self.0.is_forked() {
            self.0.show(of.clock.now_ms(), level, &of.redactor.redact(text), false);
        }
    }

    fn log(&self, level: Level, from: &str, text: &str, shown: Option<&str>, always: bool) {
        let of = &self.0.options;
        if level > of.min_level || self.0.is_forked() {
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
        if self.0.is_forked() {
            return Err(io::Error::other("the log is another process's"));
        }
        self.0.sweep()
    }

    /// Writes the line of a panic, to the file that is open and whatever its day and size are. It waits for nothing: the
    /// thread that panicked may hold what it would wait for, and the program goes on to its other hooks, or ends, after it.
    pub(crate) fn panicked(&self, place: &str, why: &str) {
        let me = &self.0;
        if me.is_forked() {
            return;
        }
        let text = match me.options.redactor.redact_at_once(why) {
            Some(why) => format!("panicked at {place}: {why}"),
            None => format!("panicked at {place}"),
        };
        // Not by the program's clock, which may wait too.
        let line = me.line(SystemClock.now_ms(), Level::Error, "panic", &text);
        // With a line break before it, whatever was written last: whoever has the writer may have left half a line. A
        // reader passes over an empty one.
        let line = format!("\n{line}");
        let writer = match me.writer.try_lock() {
            Ok(writer) => Some(writer),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        let written = match writer {
            Some(mut w) => w.open.as_mut().map(|open| open.write(me.os, &line)),
            None => me
                .spared()
                .map(|file| (&*file).write_all(format!("{line}\n").as_bytes())),
        };
        if !matches!(written, Some(Ok(()))) {
            me.dropped.fetch_add(1, Ordering::Relaxed);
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
    /// Whether this is a child of the process that opened the log.
    fn is_forked(&self) -> bool {
        std::process::id() != self.pid
    }

    /// The file that is open, for a panic while another thread, or its own, has the writer.
    fn spared(&self) -> Option<Arc<File>> {
        // Whoever changes it is done at once.
        let file = (0..1000).find_map(|_| match self.spare.try_lock() {
            Ok(file) => Some(file.clone()),
            Err(TryLockError::Poisoned(p)) => Some(p.into_inner().clone()),
            Err(TryLockError::WouldBlock) => {
                std::hint::spin_loop();
                None
            }
        });
        step("spared");
        file.flatten()
    }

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
        if w.failed_at.is_some_and(|t| !is_time(t, now)) {
            return Err(io::Error::other(w.why.clone()));
        }
        if let Some(open) = &mut w.open
            && !self.is_done(open, now)
        {
            w.failed_at = None;
            return Ok(false);
        }
        step("switching");
        let opened = self.open_segment(now);
        step("opened");
        match opened {
            Ok(open) => {
                *lock(&self.spare) = Some(open.file.clone());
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

    /// Whether a line of `now` goes to another segment.
    fn is_done(&self, open: &mut Open, now: i64) -> bool {
        if day_of(now) > open.key.day || open.size >= self.options.limits.segment_bytes {
            return true;
        }
        // Another may do where this one fails, but not on a full disk; and where a new one fails too, no third is made.
        let full = [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded];
        let fails = open
            .failed
            .is_some_and(|(t, why)| is_time(t, now) && !full.contains(&why));
        if fails && open.size > 0 {
            return true;
        }
        if !is_time(open.seen_at, now) {
            return false;
        }
        open.seen_at = now;
        // What cannot be told now is asked again.
        !is_at(&open.file, &open.path).unwrap_or(true)
    }

    /// Goes on with the newest segment that no process writes, if it is of today and not full; else makes the next.
    fn open_segment(&self, now: i64) -> io::Result<Open> {
        let dir = &self.options.dir;
        // On Windows, no other is put in its place before the end.
        let _held = lock(&self.folder).ready(dir)?;
        // Locked until the segment is, at the end: no other process is given its number, and none is compressed meanwhile.
        let gate = open_gate(dir, NEW)?;
        wait(&gate, self.os.try_lock)?;
        let found = list(dir)?;
        step("listed");
        if found.alone {
            narrow(dir);
        }
        let all = found.segments;
        // No segment is dated before another that is there, whatever the clock says: they are read in this order.
        let day = all.last().map_or(0, |s| s.key.day).max(day_of(now));
        if let Some(open) = self.go_on(&all, day, now)? {
            return Ok(open);
        }
        let last = all.iter().rev().find(|s| s.key.day == day);
        let mut key = Key {
            day,
            number: last.map_or(0, |s| s.key.number + 1),
        };
        for _ in 0..NUMBERS {
            let path = key.path(dir, Kind::Plain);
            match create(&path) {
                Ok(file) => {
                    step("made");
                    let mine = match (self.os.try_lock)(&file)? {
                        Locked::Yes => is_at(&file, &path)?,
                        // By a sweep that saw it first.
                        Locked::Busy => false,
                        Locked::Unsupported => true,
                    };
                    // Where there are no locks, another process may have had this number, and it was compressed already.
                    if mine && !key.path(dir, Kind::Gz).try_exists()? {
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
        Err(io::Error::other("no number is free for the next file"))
    }

    /// The newest segment of `day` that no process writes, if it is not full.
    fn go_on(&self, all: &[Segment], day: u32, now: i64) -> io::Result<Option<Open>> {
        for s in all.iter().rev().take_while(|s| s.key.day == day) {
            // Past one that is done, its lines would be read before older ones. One that was compressed is, whatever is
            // beside it: what is written there would take its place.
            if s.gz.is_some() || s.plain.is_none_or(|size| size >= self.options.limits.segment_bytes) {
                break;
            }
            let path = s.key.path(&self.options.dir, Kind::Plain);
            let Ok(file) = open(File::options().read(true).append(true), &path) else {
                break;
            };
            match (self.os.try_lock)(&file)? {
                Locked::Yes if is_at(&file, &path)? && narrow_file(&file).is_ok() => {
                    return Open::of(s.key, path, file, now).map(Some);
                }
                Locked::Busy => {}
                _ => break,
            }
        }
        Ok(None)
    }

    fn sweep(&self) -> io::Result<SweepReport> {
        let of = &self.options;
        // What is not written to is not changed either, and no other is put in its place before the end.
        #[cfg(windows)]
        let _held = lock(&self.folder).hold(&of.dir)?;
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
            failed: None,
            seen_at: now,
        })
    }

    /// Writes a line at the end.
    fn add(&mut self, os: Os, now: i64, line: &str) -> io::Result<()> {
        let done = self.write(os, line);
        let since = self.failed.map_or(now, |(t, _)| t);
        self.failed = done.as_ref().err().map(|e| (since, e.kind()));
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

/// Keeps them from reading a segment that was there, which another program may have made.
fn narrow_file(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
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
    #[cfg(windows)]
    use crate::step::forget;
    use crate::step::{at, tempdir};
    use crate::{Query, Reader};
    use std::cell::Cell;
    use std::sync::atomic::AtomicI64;

    fn options(dir: &Path) -> Options {
        Options {
            sweep: Sweep::Off,
            ..Options::new(dir)
        }
    }

    /// A clock that stands still until it is moved.
    #[derive(Default)]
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

    fn files(dir: &Path) -> Vec<String> {
        list(dir).unwrap().segments.iter().map(|s| s.key.to_string()).collect()
    }

    #[test]
    fn without_locks_each_log_makes_a_segment_of_its_own() {
        let tmp = tempdir();
        for _ in 0..3 {
            let os = Os {
                try_lock: |_| Ok(Locked::Unsupported),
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
        /// What it says when it has none.
        static WHY: Cell<io::ErrorKind> = const { Cell::new(io::ErrorKind::StorageFull) };
        /// How often `every_other_fails` was asked.
        static ASKED: Cell<u32> = const { Cell::new(0) };
    }

    /// Writes what there is room for, as a disk that fills up does.
    fn write_in_room(file: &File, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(ROOM.get());
        if n == 0 {
            return Err(WHY.get().into());
        }
        ROOM.set(ROOM.get() - n);
        (OS.write)(file, &bytes[..n])
    }

    #[test]
    fn half_a_line_is_set_apart_from_the_next_once_the_same_file_has_room() {
        let tmp = tempdir();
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

    /// Writes half a line at first, and has the test act before the rest of it.
    fn write_in_two(file: &File, bytes: &[u8]) -> io::Result<usize> {
        let n = (OS.write)(file, &bytes[..bytes.len().min(ROOM.get())])?;
        ROOM.set(usize::MAX);
        step("half");
        Ok(n)
    }

    // The line that is being written is broken by it, and no other is.
    #[test]
    fn a_panic_within_a_line_is_a_line_of_its_own() {
        let tmp = tempdir();
        let os = Os {
            write: write_in_two,
            ..OS
        };
        let log = Log::open_with(options(tmp.path()), os);
        log.write(Level::Info, "x", "one");
        ROOM.set(10);
        at("half", {
            let log = log.clone();
            move || log.panicked("here", "why")
        });
        log.write(Level::Info, "x", "two");
        log.write(Level::Info, "x", "three");
        let p = Reader::new(tmp.path()).page(&Query::default()).unwrap();
        let said: Vec<&str> = p.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(said, ["three", "panicked at here: why", "one"]);
        assert_eq!((p.skipped, log.dropped()), (2, 0));
    }

    // Whether the writer can be had then or not.
    #[test]
    fn a_panic_starts_with_a_line_break_whatever_was_written_last() {
        let tmp = tempdir();
        let log = Log::open(options(tmp.path()));
        for held in [false, true] {
            log.write(Level::Info, "x", "one");
            let writer = held.then(|| log.hold());
            log.panicked("here", "why");
            drop(writer);
        }
        let path = lock(&log.0.writer).open.as_ref().unwrap().path.clone();
        let raw = fs::read_to_string(path).unwrap();
        let empty: Vec<bool> = raw.lines().map(str::is_empty).collect();
        assert_eq!(empty, [false, true, false, false, true, false], "{raw}");
        let p = Reader::new(tmp.path()).page(&Query::default()).unwrap();
        assert_eq!((p.lines.len(), p.skipped, log.dropped()), (4, 0, 0));
    }

    #[test]
    fn a_segment_that_fails_is_left_for_one_other_and_on_a_full_disk_for_none() {
        for (why, want) in [(io::ErrorKind::Other, 2), (io::ErrorKind::StorageFull, 1)] {
            let tmp = tempdir();
            let clock = Arc::new(At::default());
            let o = Options {
                clock: clock.clone(),
                ..options(tmp.path())
            };
            let os = Os {
                write: write_in_room,
                ..OS
            };
            let log = Log::open_with(o, os);
            log.write(Level::Info, "x", "one");
            WHY.set(why);
            ROOM.set(0);
            for _ in 0..5 {
                clock.add(AGAIN_MS);
                log.write(Level::Info, "x", "lost");
            }
            assert_eq!((log.dropped(), files(tmp.path()).len()), (5, want));
            ROOM.set(usize::MAX);
            log.write(Level::Info, "x", "two");
            assert_eq!((log.dropped(), files(tmp.path()).len()), (5, want));
        }
    }

    /// Of the gate it can be told, and of the segment after it not.
    fn every_other_fails(file: &File) -> io::Result<Locked> {
        ASKED.set(ASKED.get() + 1);
        if ASKED.get().is_multiple_of(2) {
            return Err(io::ErrorKind::Other.into());
        }
        (OS.try_lock)(file)
    }

    #[test]
    fn a_segment_of_which_it_cannot_be_told_whether_another_writes_it_is_not_written() {
        let tmp = tempdir();
        let clock = Arc::new(At::default());
        let o = Options {
            clock: clock.clone(),
            ..options(tmp.path())
        };
        let os = Os {
            try_lock: every_other_fails,
            ..OS
        };
        let log = Log::open_with(o, os);
        for _ in 0..3 {
            log.write(Level::Info, "x", "lost");
            clock.add(AGAIN_MS);
        }
        // The same is tried each time.
        assert_eq!((log.dropped(), files(tmp.path()).len()), (3, 1));
        assert_eq!(list(tmp.path()).unwrap().segments[0].plain, Some(0));
    }

    #[test]
    fn who_keeps_the_gate_is_waited_for_once_and_not_by_each_line() {
        let tmp = tempdir();
        let gate = open_gate(tmp.path(), NEW).unwrap();
        assert_eq!(try_lock(&gate).unwrap(), Locked::Yes);
        let clock = Arc::new(At::default());
        let log = Log::open(Options {
            clock: clock.clone(),
            ..options(tmp.path())
        });
        let started = std::time::Instant::now();
        for _ in 0..10 {
            log.write(Level::Info, "x", "lost");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!((log.dropped(), files(tmp.path()).len()), (10, 0));
        drop(gate);
        clock.add(AGAIN_MS);
        log.write(Level::Info, "x", "one");
        assert_eq!((log.dropped(), files(tmp.path()).len()), (10, 1));
    }

    #[test]
    fn it_does_not_look_for_a_number_for_ever() {
        let tmp = tempdir();
        for n in 0..NUMBERS {
            fs::create_dir(tmp.path().join(format!("19700101-{n:03}.jsonl"))).unwrap();
        }
        let log = Log::open(Options {
            clock: Arc::new(At::default()),
            ..options(tmp.path())
        });
        log.write(Level::Info, "x", "lost");
        assert_eq!((log.dropped(), files(tmp.path()).len()), (1, 0));
    }

    #[test]
    fn a_segment_that_was_compressed_in_the_meantime_is_not_made_again() {
        let tmp = tempdir();
        let day = day_of(SystemClock.now_ms());
        // As if it was not there yet when the folder was read: a folder is no segment.
        fs::create_dir(tmp.path().join(format!("{day}-000.jsonl.gz"))).unwrap();
        let log = Log::open(options(tmp.path()));
        log.start("x");
        assert_eq!(log.dropped(), 0);
        assert!(!tmp.path().join(format!("{day}-000.jsonl")).exists());
        assert!(tmp.path().join(format!("{day}-001.jsonl")).exists());
    }
    /// Who may have the folder removed or renamed, or put another in its place, opens it so first: why it cannot be opened.
    #[cfg(windows)]
    fn kept_from(dir: &Path) -> Option<i32> {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x1_0000;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x200_0000;
        let opened = File::options()
            .access_mode(DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir);
        opened.err().and_then(|e| e.raw_os_error())
    }

    #[cfg(windows)]
    #[test]
    fn the_folder_stays_in_its_place_while_a_segment_is_made_in_it_and_while_it_is_swept() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let tmp = tempdir();
        // One that was there, and one that is made.
        for dir in [tmp.path().to_path_buf(), tmp.path().join("logs")] {
            let kept = |place| {
                let dir = dir.clone();
                at(place, move || {
                    assert_eq!(kept_from(&dir), Some(ERROR_SHARING_VIOLATION), "{place}")
                });
            };
            let clock = Arc::new(At::default());
            kept("made");
            let log = Log::open(Options {
                clock: clock.clone(),
                ..options(&dir)
            });
            log.write(Level::Info, "x", "one");
            kept("made");
            clock.add(86_400_000);
            log.write(Level::Info, "x", "two");
            kept("packed");
            assert_eq!(log.sweep_now().unwrap().sealed, 1);
            assert_eq!((forget(), kept_from(&dir)), (0, None));
        }
    }

    // By who may remove what is in the folder above, as in many of those that all may use.
    #[cfg(windows)]
    #[test]
    fn what_took_the_place_of_the_folder_that_was_just_made_again_is_not_written_to() {
        for linked in [false, true] {
            // Where everybody may read what is made.
            let all = std::env::var_os("ProgramData").unwrap();
            let tmp = tempfile::Builder::new().prefix("gasho-").tempdir_in(all).unwrap();
            let [dir, moved, other] = ["logs", "moved", "other"].map(|name| tmp.path().join(name));
            // With a segment that would be gone on with.
            fs::create_dir(&other).unwrap();
            fs::write(other.join("19700101-000.jsonl"), "theirs\n").unwrap();
            let clock = Arc::new(At::default());
            let log = Log::open(Options {
                clock: clock.clone(),
                ..options(&dir)
            });
            log.write(Level::Info, "x", "one");
            fs::remove_dir_all(&dir).unwrap();
            clock.add(AGAIN_MS);
            let place = dir.clone();
            at("folder made", move || {
                fs::rename(&place, &moved).unwrap();
                if linked {
                    gasho_os::fs::link_dir(&other, &place).unwrap();
                } else {
                    fs::rename(&other, &place).unwrap();
                }
            });
            for lost in 1..3 {
                log.write(Level::Info, "x", "lost");
                let there: Vec<_> = fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
                assert_eq!(there, ["19700101-000.jsonl"], "linked: {linked}");
                let held = fs::read_to_string(dir.join("19700101-000.jsonl")).unwrap();
                assert_eq!((held.as_str(), log.dropped(), forget()), ("theirs\n", lost, 0));
                clock.add(AGAIN_MS);
            }
        }
    }
}
