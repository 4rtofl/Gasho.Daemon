// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads the log a page at a time, from the newest line to the oldest, while it is written, switched and compressed.
//
// A cursor is a place in the lines of a segment. A segment keeps its name, its lines are only added to, and compressing
// it changes none of them, so that a cursor says the same place ever after.
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::str::FromStr;

use flate2::read::GzDecoder;

use crate::line::{Level, Line};
use crate::segment::{Key, Kind, list};
use crate::time::{day_of, parse_iso};

/// Where a page goes on: before this place. As text, `20270102-003:48211`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cursor {
    key: Key,
    /// In bytes, of the lines as they were written.
    offset: u64,
}

/// What `Cursor`'s `from_str` gives for a text that is not one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotACursor;

impl fmt::Display for NotACursor {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("not a place in a log")
    }
}

impl std::error::Error for NotACursor {}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}:{}", self.key, self.offset)
    }
}

impl FromStr for Cursor {
    type Err = NotACursor;

    fn from_str(text: &str) -> Result<Cursor, NotACursor> {
        let (key, offset) = text.split_once(':').ok_or(NotACursor)?;
        let cursor = Cursor {
            key: Key::parse(key).ok_or(NotACursor)?,
            offset: offset.parse().map_err(|_| NotACursor)?,
        };
        // Not "+1" or "01".
        (cursor.to_string() == text).then_some(cursor).ok_or(NotACursor)
    }
}

/// What to read. A page ends at the first of its three limits, and always goes on by a line at least.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// The `next` of the page before; None for the newest lines.
    pub before: Option<Cursor>,
    /// The most lines a page gives.
    pub limit: usize,
    /// Only lines of this time or later.
    pub since_ms: Option<i64>,
    /// Only lines before this time.
    pub until_ms: Option<i64>,
    /// Only lines at least this bad.
    pub min_level: Option<Level>,
    /// Only lines with this in their text or their origin, in any case of its ASCII letters.
    pub contains: Option<String>,
    /// How many bytes of lines a page looks through.
    pub scan_bytes: u64,
    /// How many bytes of text and origins a page gives.
    pub text_bytes: usize,
}

impl Default for Query {
    fn default() -> Self {
        Query {
            before: None,
            limit: 200,
            since_ms: None,
            until_ms: None,
            min_level: None,
            contains: None,
            scan_bytes: 8 << 20,
            text_bytes: 512 << 10,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The newest first. Those of processes that wrote at the same time are not mixed by their times: each segment is
    /// one process's.
    pub lines: Vec<Line>,
    /// Where the next page goes on, even when this one found nothing; None when there is nothing older.
    pub next: Option<Cursor>,
    /// What was looked at and is no line, as one that was cut short, and the segments that could not be read whole.
    pub skipped: u32,
}

pub struct Reader {
    dir: PathBuf,
    /// The segment read last, when it was a compressed one.
    unpacked: Option<(Key, Vec<u8>)>,
}

/// What a page looks for.
struct Wanted<'a> {
    q: &'a Query,
    /// In lower case.
    contains: Option<String>,
}

impl Wanted<'_> {
    /// The line, if it is wanted; Err when it is no line.
    fn of(&self, bytes: &[u8]) -> Result<Option<Line>, ()> {
        let line = std::str::from_utf8(bytes).ok().and_then(Line::parse).ok_or(())?;
        let q = self.q;
        let mut wanted = q.min_level.is_none_or(|l| line.level <= l);
        if q.since_ms.is_some() || q.until_ms.is_some() {
            let at = parse_iso(&line.at).ok_or(())?;
            wanted &= q.since_ms.is_none_or(|t| at >= t) && q.until_ms.is_none_or(|t| at < t);
        }
        if let Some(part) = &self.contains {
            let has = |text: &str| text.to_ascii_lowercase().contains(part.as_str());
            wanted = wanted && (has(&line.text) || has(&line.from));
        }
        Ok(wanted.then_some(line))
    }
}

impl Reader {
    pub fn new(dir: impl Into<PathBuf>) -> Reader {
        Reader {
            dir: dir.into(),
            unpacked: None,
        }
    }

    /// Reads a page. A folder that is not there has no lines. It reads files, and may unpack one: a while, for a thread
    /// that waits for nothing.
    pub fn page(&mut self, q: &Query) -> io::Result<Page> {
        let all = match list(&self.dir) {
            Ok((all, _)) => all,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        // No line is of a later day than its segment.
        let since = q.since_ms.map_or(0, day_of);
        let keys: Vec<Key> = all
            .iter()
            .rev()
            .filter(|s| (s.plain.is_some() || s.gz.is_some()) && s.key.day >= since)
            .map(|s| s.key)
            .filter(|k| q.before.is_none_or(|b| *k <= b.key))
            .collect();
        let wanted = Wanted {
            q,
            contains: q.contains.as_ref().map(|c| c.to_ascii_lowercase()),
        };
        let mut page = Page::default();
        let (mut scanned, mut given) = (0, 0);
        for (i, key) in keys.iter().enumerate() {
            let before = q.before.filter(|b| b.key == *key).map(|b| b.offset);
            let held = match self.lines_of(*key, before, &mut page.skipped) {
                Ok(held) => held,
                // Removed since: what is older goes on.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    page.skipped += 1;
                    continue;
                }
            };
            let next = |at: usize| {
                (at > 0 || i + 1 < keys.len()).then_some(Cursor {
                    key: *key,
                    offset: at as u64,
                })
            };
            // Past the last line break: what follows it is being written, or was cut short.
            let mut at = held.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
            while at > 0 {
                let start = held[..at - 1].iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
                let line = &held[start..at - 1];
                match wanted.of(line) {
                    Ok(Some(line)) => {
                        let size = line.text.len() + line.from.len();
                        if !page.lines.is_empty() && given + size > q.text_bytes {
                            page.next = next(at);
                            return Ok(page);
                        }
                        given += size;
                        page.lines.push(line);
                    }
                    Ok(None) => {}
                    // A panic starts its line with a line break.
                    Err(()) => page.skipped += u32::from(!line.is_empty()),
                }
                scanned += (at - start) as u64;
                at = start;
                if page.lines.len() >= q.limit.max(1) || given >= q.text_bytes.max(1) || scanned >= q.scan_bytes {
                    page.next = next(at);
                    return Ok(page);
                }
            }
        }
        Ok(page)
    }

    /// The lines of a segment as they were written, up to `before`.
    fn lines_of(&mut self, key: Key, before: Option<u64>, skipped: &mut u32) -> io::Result<&[u8]> {
        let plain = File::open(key.path(&self.dir, Kind::Plain));
        let bytes = match plain {
            Ok(file) => {
                let mut bytes = Vec::new();
                file.take(before.unwrap_or(u64::MAX)).read_to_end(&mut bytes)?;
                // Kept only to be given: a plain one is read again each time, as it grows.
                &self.unpacked.insert((NONE, bytes)).1
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // It is there before the plain one goes.
                if self.unpacked.as_ref().is_none_or(|(k, _)| *k != key) {
                    let file = File::open(key.path(&self.dir, Kind::Gz))?;
                    let mut bytes = Vec::new();
                    if GzDecoder::new(io::BufReader::new(file))
                        .read_to_end(&mut bytes)
                        .is_err()
                    {
                        *skipped += 1;
                    }
                    self.unpacked = Some((key, bytes));
                }
                &self.unpacked.as_ref().expect("unpacked just now").1
            }
            Err(e) => return Err(e),
        };
        let end = before.map_or(bytes.len(), |b| {
            bytes.len().min(usize::try_from(b).unwrap_or(usize::MAX))
        });
        Ok(&bytes[..end])
    }
}

/// No segment's key.
const NONE: Key = Key { day: 0, number: 0 };
