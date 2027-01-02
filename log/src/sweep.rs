// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Compresses the segments that nothing writes any more, and removes the old ones.
//
// A segment that a process writes is locked, so one whose lock can be had is left over: by a switch to the next, or by a
// process that ended. It is compressed beside itself and only then removed, the last two steps under the gate of the
// numbers (segment.rs). Whatever a sweep that ends on the way leaves (a half compressed file, or both), the next one puts
// right: while the lines are there as they were written, they are what counts, unless there are none.
//
// Where there are no locks, nothing says for sure that a file is left: one that was not written to for two days is taken to
// be, and what is written to it while it is compressed keeps it from being removed. Between that last look and the
// removal a line may still be lost, as of a process that stood still for days and goes on just then. Two sweeps may be at
// the same one there: each compresses it to a file of its own, and publishes only that.
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;

use crate::lock::{Locked, TryLock, is_at, wait};
use crate::segment::{Key, Kind, NEW, SWEEP, Segment, State, list, open, open_gate, state};
use crate::step::step;
use crate::time::{day_of, days_of, ms_of};
use crate::write::Limits;

/// Where there are no locks: how long nothing was written to a file before nothing writes it any more.
const LEFT_MS: i64 = 2 * 86_400_000;

/// What a sweep did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SweepReport {
    /// Segments compressed.
    pub sealed: u32,
    /// Segments put right that were there twice: compressed again, or, where nothing was written to it, rid of the one
    /// that was not compressed.
    pub repaired: u32,
    /// Segments removed, for their age or for the total.
    pub removed: u32,
}

/// Sweeps `dir` once. It goes on past what fails, and then gives the first failure. `WouldBlock`: another process is
/// at it, or another thread.
pub(crate) fn sweep(dir: &Path, limits: &Limits, now_ms: i64, try_lock: TryLock) -> io::Result<SweepReport> {
    // Locked until it is closed, at the end.
    let gate = open_gate(dir, SWEEP)?;
    let locks = match try_lock(&gate)? {
        Locked::Yes => true,
        Locked::Busy => return Err(io::ErrorKind::WouldBlock.into()),
        Locked::Unsupported => false,
    };
    let mut s = Sweeping {
        dir,
        now_ms,
        try_lock,
        locks,
        report: SweepReport::default(),
        failed: None,
    };
    let today = days_of(day_of(now_ms)).unwrap_or(0);
    let expired = |key: Key| days_of(key.day).is_some_and(|d| today - d > i64::from(limits.keep_days));
    let found = list(dir)?;
    // Of a sweep that ended on the way: with the gate locked, none is at it now.
    for (path, _) in &found.tmp {
        if s.locks || s.is_left(path) {
            s.remove(path);
        }
    }
    for segment in found.segments {
        s.seal(&segment, expired(segment.key));
    }
    // What is compressed, once more: the sizes are others now.
    let found = list(dir)?;
    let size = |s: &Segment| s.plain.unwrap_or(0) + s.gz.unwrap_or(0);
    let mut total: u64 = found.tmp.iter().map(|(_, size)| size).sum();
    total += found.segments.iter().map(size).sum::<u64>();
    for segment in found.segments.iter().filter(|s| s.plain.is_none()) {
        if (expired(segment.key) || total > limits.total_bytes) && s.remove(&segment.key.path(dir, Kind::Gz)) {
            s.report.removed += 1;
            total = total.saturating_sub(size(segment));
        }
    }
    s.failed.map_or(Ok(s.report), Err)
}

struct Sweeping<'a> {
    dir: &'a Path,
    now_ms: i64,
    try_lock: TryLock,
    /// Whether there are locks here.
    locks: bool,
    report: SweepReport,
    failed: Option<io::Error>,
}

impl Sweeping<'_> {
    /// Compresses the segment, or removes it when it is `expired`, if nothing writes it.
    fn seal(&mut self, segment: &Segment, expired: bool) {
        let key = segment.key;
        if segment.plain.is_none() {
            return;
        }
        let path = key.path(self.dir, Kind::Plain);
        // To write too: some file systems lock only such a file.
        let file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(e) => return self.fail(e),
        };
        let left = (self.try_lock)(&file).and_then(|locked| match locked {
            Locked::Yes => is_at(&file, &path),
            Locked::Busy => Ok(false),
            Locked::Unsupported => Ok(self.is_left(&path)),
        });
        match left {
            Ok(true) => {}
            Ok(false) => return,
            // Another time it may be told.
            Err(e) => return self.fail(e),
        }
        if expired {
            // Not compressed first: that would take room, which a full disk does not have.
            let gz = key.path(self.dir, Kind::Gz);
            if (segment.gz.is_none() || self.remove(&gz)) && self.remove(&path) {
                self.report.removed += 1;
            }
            return;
        }
        // Made by a process that ended before it wrote to it, under a number that had been used.
        if segment.gz.is_some() && file.metadata().is_ok_and(|m| m.len() == 0) {
            self.report.repaired += u32::from(self.remove(&path));
            return;
        }
        match self.compress(&file, key) {
            Ok(true) if segment.gz.is_some() => self.report.repaired += 1,
            Ok(true) => self.report.sealed += 1,
            Ok(false) => {}
            Err(e) => self.fail(e),
        }
    }

    /// Writes `<key>.jsonl.gz`, whole or not at all, and removes `<key>.jsonl`, which `file` is. False: something was
    /// written to it meanwhile, and all is as it was.
    fn compress(&self, file: &File, key: Key) -> io::Result<bool> {
        let [plain, gz] = [Kind::Plain, Kind::Gz].map(|k| key.path(self.dir, k));
        let tmp = key.new_tmp(self.dir);
        let out = open(File::options().write(true).create_new(true), &tmp)?;
        step("packing");
        let done = pack(file, out).and_then(|packed| {
            step("packed");
            // Who numbers a segment sees the one file or the other.
            let gate = open_gate(self.dir, NEW)?;
            wait(&gate, self.try_lock)?;
            if state(file)? != packed || !is_at(file, &plain)? {
                return Ok(false);
            }
            fs::rename(&tmp, &gz)?;
            // As old as what it holds, as a reader goes by that, but not before it is published: until then, its age tells
            // whether a sweep is at it. Where that fails, it is read where it need not be.
            if let Some(written) = packed.1 {
                let _ = File::options()
                    .write(true)
                    .open(&gz)
                    .and_then(|f| f.set_modified(written));
            }
            step("published");
            fs::remove_file(&plain)?;
            Ok(true)
        });
        if !matches!(done, Ok(true)) {
            let _ = fs::remove_file(&tmp);
        }
        done
    }

    /// Whether nothing was written to the file for so long that nothing will be.
    fn is_left(&self, path: &Path) -> bool {
        let written = fs::metadata(path).and_then(|m| m.modified());
        written.is_ok_and(|t| self.now_ms - ms_of(t) >= LEFT_MS)
    }

    /// Whether the file is gone now.
    fn remove(&mut self, path: &Path) -> bool {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                self.fail(e);
                false
            }
            _ => true,
        }
    }

    fn fail(&mut self, e: io::Error) {
        // Gone since the folder was read.
        if e.kind() != io::ErrorKind::NotFound {
            self.failed.get_or_insert(e);
        }
    }
}

/// Compresses what `file` holds to `out`, which is on the disk then. Gives what `file` was like, with the size of what was
/// compressed.
fn pack(mut file: &File, out: File) -> io::Result<State> {
    let (_, written) = state(file)?;
    let mut gz = GzEncoder::new(BufWriter::new(out), Compression::default());
    let packed = io::copy(&mut file, &mut gz)?;
    let mut out = gz.finish()?;
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok((packed, written))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::step::{at, tempdir};
    use std::time::{Duration, SystemTime};

    fn hours_ago(hours: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(hours * 3600)
    }

    #[test]
    fn without_locks_only_what_was_not_written_for_two_days_is_compressed() {
        let tmp = tempdir();
        let now = ms_of(SystemTime::now());
        let put = |name: &str, hours: u64| {
            let file = File::create(tmp.path().join(name)).unwrap();
            file.set_modified(hours_ago(hours)).unwrap();
        };
        let day = day_of(now);
        put(&format!("{day}-000.jsonl"), 49);
        put(&format!("{day}-001.jsonl"), 47);
        // Of a sweep that ended, and of one that may be at it.
        put(&format!("{day}-002.jsonl.gz.0123456789abcdef.tmp"), 49);
        put(&format!("{day}-003.jsonl.gz.0123456789abcdef.tmp"), 1);
        let written = || {
            let all = list(tmp.path()).unwrap().segments;
            all[0].written_ms
        };
        let before = written();
        let done = sweep(tmp.path(), &Limits::default(), now, |_| Ok(Locked::Unsupported)).unwrap();
        assert_eq!((done.sealed, done.repaired, done.removed), (1, 0, 0));
        // Compressed, it is as old as it was: a reader goes by that.
        assert_eq!(written(), before);
        let mut names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                format!("{day}-000.jsonl.gz"),
                format!("{day}-001.jsonl"),
                format!("{day}-003.jsonl.gz.0123456789abcdef.tmp")
            ]
        );
    }

    // Of a process that stood still for two days, and goes on.
    #[test]
    fn without_locks_what_is_written_while_it_is_compressed_keeps_it() {
        let tmp = tempdir();
        let now = ms_of(SystemTime::now());
        let path = tmp.path().join(format!("{}-000.jsonl", day_of(now)));
        fs::write(&path, "one\n").unwrap();
        let file = File::options().append(true).open(&path).unwrap();
        file.set_modified(hours_ago(49)).unwrap();
        at("packed", move || (&file).write_all(b"two\n").unwrap());
        let done = sweep(tmp.path(), &Limits::default(), now, |_| Ok(Locked::Unsupported)).unwrap();
        assert_eq!(done, SweepReport::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        let found = list(tmp.path()).unwrap();
        assert_eq!((found.segments.len(), found.segments[0].gz), (1, None));
        assert!(found.tmp.is_empty());
    }

    #[test]
    fn a_segment_of_which_it_cannot_be_told_whether_it_is_left_is_left_alone() {
        let tmp = tempdir();
        let path = tmp.path().join("20270102-000.jsonl");
        fs::write(&path, "one\n").unwrap();
        // The gates hold nothing.
        let done = sweep(tmp.path(), &Limits::default(), i64::MAX, |file| {
            match file.metadata()?.len() {
                0 => Ok(Locked::Yes),
                _ => Err(io::ErrorKind::Other.into()),
            }
        });
        assert_eq!(done.unwrap_err().kind(), io::ErrorKind::Other);
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\n");
        assert_eq!(list(tmp.path()).unwrap().segments.len(), 1);
    }

    #[test]
    fn one_sweeps_at_a_time() {
        let tmp = tempdir();
        let busy = sweep(tmp.path(), &Limits::default(), 0, |_| Ok(Locked::Busy));
        assert_eq!(busy.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
}
