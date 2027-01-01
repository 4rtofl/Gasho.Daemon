// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The names of a log's files, and which are in its folder.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::step::step;
use crate::time::days_of;

/// The gate of the sweep: who has it locked sweeps.
pub(crate) const GATE: &str = ".sweep";

/// What tells a segment from the others: the day it was made on and its number in that day, in the order they are
/// written and read. Numbers go past 999, so the names themselves do not sort.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Key {
    /// 20270102
    pub day: u32,
    pub number: u64,
}

/// What of a segment a file is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    /// The lines: `<key>.jsonl`.
    Plain,
    /// The lines, compressed: `<key>.jsonl.gz`.
    Gz,
    /// Being compressed: `<key>.jsonl.gz.tmp`.
    Tmp,
}

impl Key {
    /// 20270102-003
    pub fn parse(text: &str) -> Option<Key> {
        let (day, number) = text.split_once('-')?;
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let whole = day.len() == 8 && digits(day) && digits(number);
        // Three digits, or as many as it takes.
        if !whole || !(3..=15).contains(&number.len()) || (number.len() > 3 && number.starts_with('0')) {
            return None;
        }
        let key = Key {
            day: day.parse().ok()?,
            number: number.parse().ok()?,
        };
        days_of(key.day).map(|_| key)
    }

    pub fn path(self, dir: &Path, kind: Kind) -> PathBuf {
        let end = match kind {
            Kind::Plain => "jsonl",
            Kind::Gz => "jsonl.gz",
            Kind::Tmp => "jsonl.gz.tmp",
        };
        dir.join(format!("{self}.{end}"))
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:08}-{:03}", self.day, self.number)
    }
}

/// What a name of a file says; None for one that is not the log's.
fn parse_name(name: &str) -> Option<(Key, Kind)> {
    let (key, end) = name.split_once('.')?;
    let kind = match end {
        "jsonl" => Kind::Plain,
        "jsonl.gz" => Kind::Gz,
        "jsonl.gz.tmp" => Kind::Tmp,
        _ => return None,
    };
    Some((Key::parse(key)?, kind))
}

/// A segment, with the size of each of its files that is there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Segment {
    pub key: Key,
    pub plain: Option<u64>,
    pub gz: Option<u64>,
    pub tmp: Option<u64>,
}

/// The segments in a folder, the oldest first, and whether there is nothing else in it.
pub(crate) fn list(dir: &Path) -> io::Result<(Vec<Segment>, bool)> {
    let mut all = std::collections::BTreeMap::new();
    let mut alone = true;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((key, kind)) = name.to_str().and_then(parse_name) else {
            alone &= name.to_str() == Some(GATE);
            continue;
        };
        step("listing");
        // One that is gone by now, or is a folder or a link, is not the log's.
        let Some(meta) = entry.metadata().ok().filter(|m| m.is_file()) else {
            continue;
        };
        let s = all.entry(key).or_insert(Segment {
            key,
            plain: None,
            gz: None,
            tmp: None,
        });
        // Windows tells the size in a folder's list late while a file is open: of one that is written, it is asked itself.
        let asked = (cfg!(windows) && kind == Kind::Plain).then(|| fs::metadata(entry.path()).ok());
        let size = Some(asked.flatten().unwrap_or(meta).len());
        match kind {
            Kind::Plain => s.plain = size,
            Kind::Gz => s.gz = size,
            Kind::Tmp => s.tmp = size,
        }
    }
    Ok((all.into_values().collect(), alone))
}

/// Opens a file that only the person's user may read, when it makes one.
pub(crate) fn open(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_read_as_it_is_written_and_no_other_is() {
        let key = |day, number| Key { day, number };
        for (name, want, kind) in [
            ("20270102-000.jsonl", key(20_270_102, 0), Kind::Plain),
            ("20270102-999.jsonl.gz", key(20_270_102, 999), Kind::Gz),
            ("20270102-1000.jsonl.gz.tmp", key(20_270_102, 1000), Kind::Tmp),
        ] {
            assert_eq!(parse_name(name), Some((want, kind)));
            assert_eq!(want.path(Path::new(""), kind), Path::new(name));
        }
        for name in [
            "",
            ".sweep",
            "20270102-000",
            "20270102-000.json",
            "20270102-000.jsonl.bak",
            "20270102-00.jsonl",
            "20270102-0000.jsonl",
            "20270102-+00.jsonl",
            "20270102-9999999999999999.jsonl",
            "20270230-000.jsonl",
            "2027010-000.jsonl",
            "a20270102-000.jsonl",
        ] {
            assert_eq!(parse_name(name), None, "{name}");
        }
        assert!(key(20_270_102, 999) < key(20_270_102, 1000));
        assert!(key(20_270_102, 1000) < key(20_270_103, 0));
    }
}
