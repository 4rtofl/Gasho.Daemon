// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Compresses the segments that nothing writes any more, and removes the old ones.
//
// A segment that a process writes is locked, so one whose lock can be had is left over: by a switch to the next, or by a
// process that ended. It is compressed beside itself and only then removed. Whatever a sweep that ends on the way leaves
// (a half compressed file, or both), the next one puts right: while the lines are there as they were written, they are
// what counts.
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;

use crate::lock::{Locked, TryLock, is_at};
use crate::segment::{GATE, Key, Kind, Segment, list, open};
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
    /// Segments compressed again, over what an earlier sweep left.
    pub repaired: u32,
    /// Segments removed, for their age or for the total.
    pub removed: u32,
}

/// Sweeps `dir` once. It goes on past what fails, and then gives the first failure. `WouldBlock`: another process is
/// at it, or another thread.
pub(crate) fn sweep(dir: &Path, limits: &Limits, now_ms: i64, try_lock: TryLock) -> io::Result<SweepReport> {
    // Locked until it is closed, at the end.
    let gate = open(
        File::options().write(true).create(true).truncate(false),
        &dir.join(GATE),
    )?;
    let locks = match try_lock(&gate) {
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
    for segment in list(dir)?.0 {
        s.seal(&segment, expired(segment.key));
    }
    // What is compressed, once more: the sizes are others now.
    let all = list(dir)?.0;
    let size = |s: &Segment| s.plain.unwrap_or(0) + s.gz.unwrap_or(0) + s.tmp.unwrap_or(0);
    let mut total: u64 = all.iter().map(size).sum();
    for segment in all.iter().filter(|s| s.plain.is_none() && s.gz.is_some()) {
        if (expired(segment.key) || total > limits.total_bytes) && s.remove(segment.key, Kind::Gz) {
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
        // A sweep that ended on the way: with the gate locked, none is at it now.
        if segment.tmp.is_some() && (self.locks || self.is_left(&key.path(self.dir, Kind::Tmp))) {
            self.remove(key, Kind::Tmp);
        }
        if segment.plain.is_none() {
            return;
        }
        let path = key.path(self.dir, Kind::Plain);
        // To write too: some file systems lock only such a file.
        let file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(e) => return self.fail(e),
        };
        let left = match (self.try_lock)(&file) {
            Locked::Yes => is_at(&file, &path),
            Locked::Busy => false,
            Locked::Unsupported => self.is_left(&path),
        };
        if !left {
            return;
        }
        if expired {
            // Not compressed first: that would take room, which a full disk does not have.
            if (segment.gz.is_none() || self.remove(key, Kind::Gz)) && self.remove(key, Kind::Plain) {
                self.report.removed += 1;
            }
            return;
        }
        match compress(&file, self.dir, key) {
            Ok(()) if segment.gz.is_some() => self.report.repaired += 1,
            Ok(()) => self.report.sealed += 1,
            Err(e) => self.fail(e),
        }
    }

    /// Whether nothing was written to the file for so long that nothing will be.
    fn is_left(&self, path: &Path) -> bool {
        let written = fs::metadata(path).and_then(|m| m.modified());
        written.is_ok_and(|t| self.now_ms - ms_of(t) >= LEFT_MS)
    }

    /// Whether the file is gone now.
    fn remove(&mut self, key: Key, kind: Kind) -> bool {
        match fs::remove_file(key.path(self.dir, kind)) {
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

/// Writes `<key>.jsonl.gz`, whole or not at all, and removes `<key>.jsonl`, which `file` is.
fn compress(mut file: &File, dir: &Path, key: Key) -> io::Result<()> {
    let tmp = key.path(dir, Kind::Tmp);
    // Where there are no locks, another process may be at it: then its file is there.
    let out = open(File::options().write(true).create_new(true), &tmp)?;
    let write = || {
        let mut gz = GzEncoder::new(BufWriter::new(out), Compression::default());
        io::copy(&mut file, &mut gz)?;
        let mut out = gz.finish()?;
        out.flush()?;
        out.get_ref().sync_all()?;
        drop(out);
        step("packed");
        fs::rename(&tmp, key.path(dir, Kind::Gz))
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    step("published");
    fs::remove_file(key.path(dir, Kind::Plain))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn without_locks_only_what_was_not_written_for_two_days_is_compressed() {
        let tmp = tempfile::tempdir().unwrap();
        let now = ms_of(SystemTime::now());
        let put = |name: &str, hours: u64| {
            let file = File::create(tmp.path().join(name)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
                .unwrap();
        };
        let day = day_of(now);
        put(&format!("{day}-000.jsonl"), 49);
        put(&format!("{day}-001.jsonl"), 47);
        // Of a sweep that ended, and of one that may be at it.
        put(&format!("{day}-002.jsonl.gz.tmp"), 49);
        put(&format!("{day}-003.jsonl.gz.tmp"), 1);
        let done = sweep(tmp.path(), &Limits::default(), now, |_| Locked::Unsupported).unwrap();
        assert_eq!((done.sealed, done.repaired, done.removed), (1, 0, 0));
        let mut names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                ".sweep".to_string(),
                format!("{day}-000.jsonl.gz"),
                format!("{day}-001.jsonl"),
                format!("{day}-003.jsonl.gz.tmp")
            ]
        );
    }

    #[test]
    fn one_sweeps_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let busy = sweep(tmp.path(), &Limits::default(), 0, |_| Locked::Busy);
        assert_eq!(busy.unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
}
