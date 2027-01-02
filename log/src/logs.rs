// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `<program> logs`: prints the log of a program, whether it runs or not. gasho-daemon and gasho-senju have it from here, and
// gasho-hub does the same in Go: the arguments, the lines and the order are to be the same in all three.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::line::{Level, Line, line_text};
use crate::read::{Query, Reader};
use crate::time::{Clock, DAY_MS, SystemClock, parse_iso, written};

/// The arguments of `logs_command`, for a program's usage.
pub const LOGS_ARGS: &str =
    "[--since WHEN] [--until WHEN] [--level error|warn|info|debug] [--grep TEXT] [--limit LINES] [--json]";
const WHEN: &str =
    "WHEN is a day (2027-01-02), a time of today (12:04) or both (\"2027-01-02 12:04\"), as the clocks here show it";
/// How many lines are printed when no number is given: the newest.
const LINES: usize = 200;
const HOUR_MS: i64 = 3_600_000;
/// How many lines are held at once, when more are printed.
const HELD: usize = 10_000;

/// Where the command runs.
struct Here<'a> {
    now_ms: i64,
    /// How many milliseconds the local time is ahead of UTC at a time.
    offset: &'a dyn Fn(i64) -> i64,
    held: usize,
}

/// Prints the log in `dir` (None: it is turned off) as `args` ask, which are what follows `logs`: the newest lines, the
/// oldest of them first, each as `line_text` has it. Where there are none, it says so on stderr, which is no failure; nor is
/// it one when nobody reads what it prints any more (`| head`), or when there are files that cannot be read, of which a line
/// on stderr tells. But when that is so of all that it looked at, it has failed. Err: why, for stderr.
pub fn logs_command(dir: Option<&Path>, args: &[String]) -> Result<(), String> {
    let here = Here {
        now_ms: SystemClock.now_ms(),
        offset: &|ms| gasho_os::time::offset(ms.div_euclid(1000)).unwrap_or(0) * 1000,
        held: HELD,
    };
    let mut out = BufWriter::new(io::stdout().lock());
    run(dir, args, &here, &mut out, &mut io::stderr())
}

fn run(
    dir: Option<&Path>,
    args: &[String],
    here: &Here,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let Asked { mut q, limit, json } =
        asked(args, here).map_err(|why| format!("{why}\nusage: logs {LOGS_ARGS}\n{WHEN}"))?;
    let Some(dir) = dir else {
        let _ = writeln!(err, "there is no log: it is turned off");
        return Ok(());
    };
    let mut reader = Reader::new(dir);
    // What cannot be read, and whether anything can be.
    let (mut unread, mut readable) = (BTreeMap::new(), false);
    let mut read = |q: &Query| {
        let make = |bytes: &[u8], at: i64, line: Line| {
            if json {
                String::from_utf8_lossy(bytes).into_owned()
            } else {
                line_text(at, (here.offset)(at), line.level, &line.from, &line.text)
            }
        };
        // Nothing is hidden: who runs this may read the files.
        let page = reader.read(q, |_| {}, make);
        let mut page = page.map_err(|e| format!("cannot read the log in {}: {e}", dir.display()))?;
        unread.extend(page.unread.drain(..));
        readable |= page.read;
        Ok::<_, String>(page)
    };
    // Pages go from the newest line to the oldest, and are printed the other way round. So they are read once to find
    // where each starts, and again, from the oldest on, to print them. The newest is kept, as what is written meanwhile
    // would be in it the second time.
    let mut left = limit;
    q.limit = left.min(here.held);
    let newest = read(&q)?;
    left -= newest.lines.len();
    let mut next = newest.next;
    let mut older = Vec::new();
    while let Some(at) = next.filter(|_| left > 0) {
        q.before = Some(at);
        q.limit = left.min(here.held);
        let page = read(&q)?;
        left -= page.lines.len();
        next = page.next;
        if !page.lines.is_empty() {
            older.push((at, q.limit));
        }
    }
    let mut printed = true;
    while let Some((at, lines)) = older.pop().filter(|_| printed) {
        q.before = Some(at);
        q.limit = lines;
        printed = print(&read(&q)?.lines, out)?;
    }
    if printed {
        print(&newest.lines, out)?;
    }
    if let Some((key, why)) = unread.last_key_value() {
        let files = match unread.len() {
            1 => "a file".to_string(),
            n => format!("{n} files"),
        };
        let said = format!(
            "cannot read all of {files} of the log in {}: {key}: {why}",
            dir.display()
        );
        if !readable {
            return Err(said);
        }
        let _ = writeln!(err, "{said}");
    }
    if left == limit {
        let _ = writeln!(err, "there are no such lines in {}", dir.display());
    }
    Ok(())
}

/// Prints the lines, the last one first. False when nobody reads them any more.
fn print(lines: &[String], out: &mut dyn Write) -> Result<bool, String> {
    let mut lines = lines.iter().rev();
    let printed = lines.try_for_each(|l| out.write_all(format!("{l}\n").as_bytes()));
    match printed.and_then(|()| out.flush()) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(format!("cannot print the log: {e}")),
    }
}

struct Asked {
    q: Query,
    /// How many lines are printed in all.
    limit: usize,
    json: bool,
}

/// What the arguments say, each `--name value` or `--name=value`. Err: what is wrong with them.
fn asked(args: &[String], here: &Here) -> Result<Asked, String> {
    let mut asked = Asked {
        q: Query::default(),
        limit: LINES,
        json: false,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--json" {
            asked.json = true;
            continue;
        }
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        if !["--since", "--until", "--level", "--grep", "--limit"].contains(&name) {
            return Err(format!("logs does not take {arg}"));
        }
        let Some(value) = value.or_else(|| args.next().map(String::as_str)) else {
            return Err(format!("{name} is without a value"));
        };
        let wrong = |what: &str| format!("{name} is {what}, not {value}");
        match name {
            "--since" => asked.q.since_ms = Some(when(value, false, here).map_err(wrong)?),
            "--until" => asked.q.until_ms = Some(when(value, true, here).map_err(wrong)?),
            "--level" => {
                let level = Level::parse(value).ok_or_else(|| wrong("error, warn, info or debug"))?;
                asked.q.min_level = Some(level);
            }
            "--grep" => asked.q.contains = Some(value.into()),
            _ => {
                let lines = value.parse().map_err(|_| wrong("a number of lines (0: all)"))?;
                asked.limit = if lines == 0 { usize::MAX } else { lines };
            }
        }
    }
    Ok(asked)
}

/// The time that `text` says: `WHEN`, or in UTC as the files have it. Of a day alone it is the start, or `to_its_end` that
/// of the next one. Of a time that the clocks show twice, as they are set back, it is the first, or `to_its_end` the last.
/// Err: what it is to be, and is not.
fn when(text: &str, to_its_end: bool, here: &Here) -> Result<i64, &'static str> {
    const START: &str = "00:00:00.000";
    const WHAT: &str = "a day or a time";
    if let Some(at) = parse_iso(text) {
        return Ok(at);
    }
    let today = written(here.now_ms.saturating_add((here.offset)(here.now_ms)), ' ');
    let (day, time) = match text.split_once(['T', ' ']) {
        Some((day, time)) => (day, Some(time)),
        None if text.contains(':') => (&today[..10], Some(text)),
        None => (text, None),
    };
    // Up to the minutes, the seconds or the milliseconds.
    if time.is_some_and(|t| ![5, 8, 12].contains(&t.len())) {
        return Err(WHAT);
    }
    let filled = time.unwrap_or_default();
    let local = parse_iso(&format!("{day}T{filled}{}Z", &START[filled.len()..])).ok_or(WHAT)?;
    if time.is_none() {
        let days = i64::from(to_its_end);
        return Ok(start_of(local + days * DAY_MS, here.offset));
    }
    let times = times_of(local, here.offset);
    let time = if to_its_end { times.last() } else { times.first() };
    time.copied().ok_or("a time that the clocks here do not skip")
}

/// What the clocks are ahead of UTC some time around `local`, which is told as if they showed UTC. They are less than 16
/// hours off it anywhere.
fn offsets(local: i64, offset: &dyn Fn(i64) -> i64) -> BTreeSet<i64> {
    (-16..=16).map(|hours| offset(local + hours * HOUR_MS)).collect()
}

/// The times at which the clocks show `local`, the first one first: none when they skip it, and more than one when they are
/// set back past it.
fn times_of(local: i64, offset: &dyn Fn(i64) -> i64) -> Vec<i64> {
    // From what is the most ahead on, which shows it the earliest.
    let times = offsets(local, offset).into_iter().rev().map(|ahead| local - ahead);
    times.filter(|t| t + offset(*t) == local).collect()
}

/// When the day begins whose midnight is `local`: when the clocks show that first, or are set past it.
fn start_of(local: i64, offset: &dyn Fn(i64) -> i64) -> i64 {
    if let Some(first) = times_of(local, offset).first() {
        return *first;
    }
    let offsets = offsets(local, offset);
    let ahead = |by: Option<&i64>| local - by.copied().unwrap_or(0);
    // Before the change the clocks show less, and from it on more.
    let (mut before, mut from) = (ahead(offsets.last()), ahead(offsets.first()));
    while from - before > 1 {
        let t = before + (from - before) / 2;
        if t + offset(t) < local {
            before = t;
        } else {
            from = t;
        }
    }
    from
}

#[cfg(test)]
mod tests;
