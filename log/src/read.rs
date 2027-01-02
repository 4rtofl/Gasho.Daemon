// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads the log a page at a time, from the newest line to the oldest, while it is written, switched and compressed.
//
// A cursor is a place in the lines of a segment. A segment keeps its name, its lines are only added to, and compressing
// it changes none of them, so that a cursor says the same place ever after.
//
// What a page costs does not depend on what is in the files: a segment is read from its end, a piece at a time, a line has
// a most that is looked at, and what a compressed segment is unpacked to has one too.
use std::borrow::Cow;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::str::FromStr;

use flate2::read::GzDecoder;

use crate::line::{Level, Line};
use crate::redact::Redactor;
use crate::segment::{Key, Kind, State, list_for_reader, open_to_read, state};
use crate::time::parse_iso;

/// How much of a file is read at once.
const PIECE: u64 = 64 << 10;
/// A longer line is passed over. One has 8 KiB of text (`Limits::line_bytes`), each byte of which JSON may make six.
const LONGEST: u64 = 512 << 10;
/// A compressed segment is unpacked up to this, as by gasho-hub: some three times what one holds (`Limits::segment_bytes`).
const UNPACKED: u64 = 32 << 20;
/// How much earlier than its last line a file may be said to have been written: a system's times of files are coarser than
/// its clock, by two seconds at most.
const EARLIER_MS: i64 = 2000;

/// What a screen may ask of a log at once (`Query::asked`): this many lines, a text of this many characters to look for, and
/// this much text in all, which as JSON is half a MiB at worst.
const ASKED_LINES: i64 = 500;
const ASKED_CHARS: usize = 200;
const ASKED_BYTES: usize = 64 << 10;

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

/// What to read. A page ends at the first of its three limits. It always goes on by a line at least, so that its `next` is
/// older than its `before`: so each limit may be exceeded by that one line, which is half a MiB long at most.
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

impl Query {
    /// What a screen asks for in log.get of protocol.ts, within what one answer may hold: `limit` is taken as the nearest
    /// that may be. None when `cursor` is no `Cursor`, or `contains` is too long.
    pub fn asked(cursor: Option<&str>, contains: Option<String>, limit: i64) -> Option<Query> {
        if contains.as_ref().is_some_and(|c| c.chars().count() > ASKED_CHARS) {
            return None;
        }
        Some(Query {
            before: cursor.map(str::parse::<Cursor>).transpose().ok()?,
            limit: limit.clamp(1, ASKED_LINES) as usize,
            contains,
            text_bytes: ASKED_BYTES,
            ..Query::default()
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The newest first. Those of processes that wrote at the same time are not mixed by their times: each segment is
    /// one process's.
    pub lines: Vec<Line>,
    /// Where the next page goes on, even when this one found nothing; None when there is nothing older.
    pub next: Option<Cursor>,
    /// What was looked at and is no line, as one that was cut short or is longer than half a MiB, and the segments that
    /// could not be read whole: of a compressed one that is broken, or unpacks to more than 32 MiB, what comes
    /// before that is read. What follows the last line break of a segment is not counted: it is being written.
    pub skipped: u32,
}

/// A page whose lines were made something else of.
pub(crate) struct Made<T> {
    pub lines: Vec<T>,
    pub next: Option<Cursor>,
    pub skipped: u32,
    /// The segments of which not all could be read, and why.
    pub unread: Vec<(Key, String)>,
    /// Whether anything of any segment could be.
    pub read: bool,
}

impl<T> Made<T> {
    fn miss(&mut self, key: Key, why: String) {
        self.skipped += 1;
        self.unread.push((key, why));
    }
}

impl From<Made<Line>> for Page {
    fn from(made: Made<Line>) -> Page {
        Page {
            lines: made.lines,
            next: made.next,
            skipped: made.skipped,
        }
    }
}

pub struct Reader {
    dir: PathBuf,
    /// `UNPACKED`, or what a test has in its place.
    most: u64,
    /// The compressed segment read last.
    unpacked: Option<Unpacked>,
}

struct Unpacked {
    key: Key,
    /// The file's.
    state: State,
    lines: Vec<u8>,
    /// Why these are not all.
    broken: Option<String>,
}

/// What a page looks for.
struct Wanted<'a> {
    q: &'a Query,
    /// In lower case.
    contains: Option<String>,
}

impl Wanted<'_> {
    /// The line and its time, if it is wanted; Err when it is no line. What is looked for in it is what `hide` leaves.
    fn of(&self, bytes: &[u8], hide: impl Fn(&mut Line)) -> Result<Option<(i64, Line)>, ()> {
        let mut line = std::str::from_utf8(bytes).ok().and_then(Line::parse).ok_or(())?;
        let at = parse_iso(&line.at).ok_or(())?;
        let q = self.q;
        let wanted = q.min_level.is_none_or(|l| line.level <= l)
            && q.since_ms.is_none_or(|t| at >= t)
            && q.until_ms.is_none_or(|t| at < t);
        if !wanted {
            return Ok(None);
        }
        hide(&mut line);
        let found = self.contains.as_ref().is_none_or(|part| {
            let has = |text: &str| text.to_ascii_lowercase().contains(part.as_str());
            has(&line.text) || has(&line.from)
        });
        Ok(found.then_some((at, line)))
    }
}

impl Reader {
    pub fn new(dir: impl Into<PathBuf>) -> Reader {
        Reader {
            dir: dir.into(),
            most: UNPACKED,
            unpacked: None,
        }
    }

    /// Reads a page. A folder that is not there has no lines. It reads files, and may unpack one: a while, for a thread
    /// that waits for nothing. The lines are as the files have them, for who may read those too; for others, `Pages`.
    pub fn page(&mut self, q: &Query) -> io::Result<Page> {
        Ok(self.read(q, |_| {}, |_, _, line| line)?.into())
    }

    /// A page for who is not to know what `redactor` hides, though the files have it: a line is found, and counted, by what
    /// is left of it. Else who asks for one text after another would learn what was hidden by which of them is found.
    pub(crate) fn page_without(&mut self, q: &Query, redactor: &Redactor) -> io::Result<Page> {
        let hide = |line: &mut Line| {
            line.from = redactor.redact(&line.from).into_owned();
            line.text = redactor.redact(&line.text).into_owned();
        };
        Ok(self.read(q, hide, |_, _, line| line)?.into())
    }

    /// A page of what `make` makes of each line: of it as the file has it, its time, and what it says once `hide` is done
    /// with it.
    pub(crate) fn read<T>(
        &mut self,
        q: &Query,
        hide: impl Fn(&mut Line),
        make: impl Fn(&[u8], i64, Line) -> T,
    ) -> io::Result<Made<T>> {
        let all = match list_for_reader(&self.dir) {
            Ok(all) => all,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        // Not by its day: a segment has lines of the days after it too, as of a panic.
        let older = |written_ms: i64| q.since_ms.is_some_and(|t| written_ms.saturating_add(EARLIER_MS) < t);
        let keys: Vec<Key> = all
            .iter()
            .rev()
            .filter(|s| !older(s.written_ms))
            .map(|s| s.key)
            .filter(|k| q.before.is_none_or(|b| *k <= b.key))
            .collect();
        let wanted = Wanted {
            q,
            contains: q.contains.as_ref().map(|c| c.to_ascii_lowercase()),
        };
        let mut page = Made {
            lines: Vec::new(),
            next: None,
            skipped: 0,
            unread: Vec::new(),
            read: false,
        };
        let (mut scanned, mut given) = (0, 0);
        for (i, key) in keys.iter().enumerate() {
            let before = q.before.filter(|b| b.key == *key).map(|b| b.offset);
            let (mut held, mut at) = match self.open(*key, before) {
                Ok((held, at, broken)) => {
                    page.read |= at == 0 && broken.is_none();
                    if let Some(why) = broken {
                        page.miss(*key, why);
                    }
                    (held, at)
                }
                // Removed since: what is older goes on.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    page.miss(*key, e.to_string());
                    continue;
                }
            };
            let next = |at: u64| (at > 0 || i + 1 < keys.len()).then_some(Cursor { key: *key, offset: at });
            while at > 0 {
                let (start, found) = match held.before(at) {
                    Ok(found) => found,
                    Err(e) => {
                        page.miss(*key, e.to_string());
                        break;
                    }
                };
                page.read = true;
                match found {
                    Found::Line(bytes) => match wanted.of(bytes, &hide) {
                        Ok(Some((time, line))) => {
                            let size = line.text.len() + line.from.len();
                            if !page.lines.is_empty() && given + size > q.text_bytes {
                                page.next = next(at);
                                return Ok(page);
                            }
                            given += size;
                            page.lines.push(make(bytes, time, line));
                        }
                        Ok(None) => {}
                        // A panic starts its line with a line break.
                        Err(()) => page.skipped += u32::from(!bytes.is_empty()),
                    },
                    Found::TooLong => page.skipped += 1,
                    Found::Rest => {}
                }
                scanned += at - start;
                at = start;
                if page.lines.len() >= q.limit.max(1) || given >= q.text_bytes.max(1) || scanned >= q.scan_bytes {
                    page.next = next(at);
                    return Ok(page);
                }
            }
        }
        Ok(page)
    }

    /// The lines of a segment as they were written, where to go on in them from, and why they are not all.
    fn open(&mut self, key: Key, before: Option<u64>) -> io::Result<(Back<'_>, u64, Option<String>)> {
        let upto = |len: u64| before.map_or(len, |b| b.min(len));
        match open_to_read(&key.path(&self.dir, Kind::Plain)) {
            Ok(file) => {
                let len = file.metadata()?.len();
                // With nothing in it, it was made under a number that had been used, if a compressed one is there.
                if len > 0 {
                    let at = upto(len);
                    let held = Back {
                        file: Some(file),
                        start: at,
                        held: Cow::Owned(Vec::new()),
                    };
                    return Ok((held, at, None));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // It is there before the plain one goes.
        let file = open_to_read(&key.path(&self.dir, Kind::Gz))?;
        let state = state(&file)?;
        let of = match self.unpacked.take() {
            Some(of) if of.key == key && of.state == state => of,
            _ => unpack(file, key, state, self.most),
        };
        let of = self.unpacked.insert(of);
        let held = Back {
            file: None,
            start: 0,
            held: Cow::Borrowed(&of.lines),
        };
        Ok((held, upto(of.lines.len() as u64), of.broken.clone()))
    }
}

fn unpack(file: File, key: Key, state: State, most: u64) -> Unpacked {
    let mut lines = Vec::new();
    // One more, to tell whether there is more.
    let read = GzDecoder::new(BufReader::new(file))
        .take(most.saturating_add(1))
        .read_to_end(&mut lines);
    let too_large = || format!("it is larger than {most} bytes");
    let broken = match read {
        Err(e) => Some(e.to_string()),
        Ok(_) => (lines.len() as u64 > most).then(too_large),
    };
    lines.truncate(usize::try_from(most).unwrap_or(usize::MAX));
    Unpacked {
        key,
        state,
        lines,
        broken,
    }
}

/// The lines of a segment, read from the end to the start.
struct Back<'a> {
    /// What is before `start`, if that is not all held.
    file: Option<File>,
    /// Where `held` starts.
    start: u64,
    held: Cow<'a, [u8]>,
}

/// What is before a place.
enum Found<'a> {
    /// What is between two line breaks, without them.
    Line(&'a [u8]),
    /// The end of what is longer than a line may be.
    TooLong,
    /// More of that, or what no line break follows.
    Rest,
}

impl Back<'_> {
    /// What is before `at`, which is not 0, and where that starts.
    fn before(&mut self, at: u64) -> io::Result<(u64, Found<'_>)> {
        // Elsewhere than past a line break, it is at the end of what is written, or within what is too long.
        let ended = self.last_break(at - 1, at)?.is_some();
        let end = at - u64::from(ended);
        // With the line break before it.
        let most = end.saturating_sub(LONGEST + 1);
        let start = match self.last_break(most, end)? {
            Some(at) => at + 1,
            None if end <= LONGEST => 0,
            None => {
                let found = if ended { Found::TooLong } else { Found::Rest };
                return Ok((end - LONGEST, found));
            }
        };
        if !ended {
            return Ok((start, Found::Rest));
        }
        let of = |at: u64| (at - self.start) as usize;
        Ok((start, Found::Line(&self.held[of(start)..of(end)])))
    }

    /// The last line break from `from` on and before `to`, up to which all is held that was read.
    fn last_break(&mut self, from: u64, to: u64) -> io::Result<Option<u64>> {
        let mut upto = to;
        loop {
            let low = from.max(self.start);
            if low < upto {
                let part = &self.held[(low - self.start) as usize..(upto - self.start) as usize];
                if let Some(i) = part.iter().rposition(|b| *b == b'\n') {
                    return Ok(Some(low + i as u64));
                }
                upto = low;
            }
            if self.start <= from {
                return Ok(None);
            }
            self.read_before(to)?;
        }
    }

    /// Reads the piece before what is held, and lets go of what is held from `to` on.
    fn read_before(&mut self, to: u64) -> io::Result<()> {
        let Some(file) = &mut self.file else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        let start = self.start.saturating_sub(PIECE);
        let mut held = vec![0; (self.start - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut held)?;
        held.extend_from_slice(&self.held[..(to - self.start) as usize]);
        self.start = start;
        self.held = Cow::Owned(held);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, SystemTime};

    use flate2::write::GzEncoder;

    use super::*;
    use crate::step::tempdir;

    /// A line of `len` bytes.
    fn line(len: u64) -> String {
        let of = |pad: usize| {
            let line = Line {
                at: "2027-01-02T00:00:00.000Z".into(),
                level: Level::Info,
                from: "x".into(),
                text: "a".repeat(pad),
            };
            line.to_json()
        };
        let line = of(len as usize - of(0).len());
        assert_eq!(line.len() as u64, len);
        line
    }

    fn gz(text: &str) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text.as_bytes()).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn a_line_may_be_as_long_wherever_it_is_and_no_longer() {
        let q = Query {
            text_bytes: usize::MAX,
            ..Query::default()
        };
        for (len, want) in [(LONGEST - 1, (3, 0)), (LONGEST, (3, 0)), (LONGEST + 1, (1, 2))] {
            let long = line(len);
            let text = format!("{long}\n{}\n{long}\n", line(100));
            let tmp = tempdir();
            std::fs::write(tmp.path().join("20270102-000.jsonl"), &text).unwrap();
            let p = Reader::new(tmp.path()).page(&q).unwrap();
            assert_eq!((p.lines.len(), p.skipped), want, "{len}");
            std::fs::remove_file(tmp.path().join("20270102-000.jsonl")).unwrap();
            std::fs::write(tmp.path().join("20270102-000.jsonl.gz"), gz(&text)).unwrap();
            let p = Reader::new(tmp.path()).page(&q).unwrap();
            assert_eq!((p.lines.len(), p.skipped), want, "{len}, compressed");
        }
    }

    // A file of a few KiB may unpack to as many GiB.
    #[test]
    fn a_compressed_segment_is_unpacked_up_to_a_size_and_no_further() {
        let tmp = tempdir();
        assert_eq!(Reader::new(tmp.path()).most, 32 << 20);
        for (lines, want) in [(40, (40, 0)), (41, (40, 1))] {
            let text = format!("{}\n", line(99)).repeat(lines);
            std::fs::write(tmp.path().join("20270102-000.jsonl.gz"), gz(&text)).unwrap();
            let mut reader = Reader::new(tmp.path());
            reader.most = 4000;
            for _ in 0..2 {
                let p = reader.page(&Query::default()).unwrap();
                assert_eq!((p.lines.len(), p.skipped), want);
            }
            assert_eq!(reader.unpacked.as_ref().unwrap().lines.len(), 4000);
        }
    }

    // As after one of the same name was removed: what was unpacked before is another's.
    #[test]
    fn a_compressed_segment_that_is_another_by_now_is_read_again() {
        let tmp = tempdir();
        let mut reader = Reader::new(tmp.path());
        for lines in 1..=3 {
            let text = format!("{}\n", line(99)).repeat(lines);
            let path = tmp.path().join("20270102-000.jsonl.gz");
            std::fs::write(&path, gz(&text)).unwrap();
            let written = SystemTime::UNIX_EPOCH + Duration::from_secs(lines as u64);
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(written).unwrap();
            assert_eq!(reader.page(&Query::default()).unwrap().lines.len(), lines);
        }
    }
}
