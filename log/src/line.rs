// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fmt;

use serde_json::Value;

use crate::time::{parse_iso, written};

/// How bad a line is, the worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warn => "warn",
            Level::Info => "info",
            Level::Debug => "debug",
        }
    }

    /// The level that `as_str` writes so.
    pub fn parse(text: &str) -> Option<Level> {
        [Level::Error, Level::Warn, Level::Info, Level::Debug]
            .into_iter()
            .find(|l| l.as_str() == text)
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A line of the log.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// UTC: 2027-01-02T03:04:05.678Z
    pub at: String,
    pub level: Level,
    /// The part of the program that wrote it.
    pub from: String,
    pub text: String,
}

impl Line {
    /// The line as a file holds it, without its line break: always with the keys in this order.
    pub fn to_json(&self) -> String {
        let quoted = |s: &str| Value::from(s).to_string();
        format!(
            r#"{{"at":{},"level":"{}","from":{},"text":{}}}"#,
            quoted(&self.at),
            self.level,
            quoted(&self.from),
            quoted(&self.text)
        )
    }

    /// When it was written, in milliseconds since 1970-01-01T00:00:00Z. None when `at` is no time as above, which that of
    /// a line of a `Page` always is.
    pub fn at_ms(&self) -> Option<i64> {
        parse_iso(&self.at)
    }

    /// What `to_json` wrote, or a later version with more keys; None for anything else, as a line that was cut short.
    pub fn parse(json: &str) -> Option<Line> {
        let v: Value = serde_json::from_str(json).ok()?;
        let of = |k: &str| v.get(k).and_then(Value::as_str);
        Some(Line {
            at: of("at")?.into(),
            level: Level::parse(of("level")?)?,
            from: of("from")?.into(),
            text: of("text")?.into(),
        })
    }
}

/// A line as a person reads it, in a terminal (`logs_command`) and in what an app saves:
/// `2027-01-02 12:04:05.678 warn hub: <text>`, with the time where local time is `offset_ms` ahead of UTC. What follows a
/// line break in the text is set in by four spaces. Any other control character than a tab is written as U+FFFD, as a
/// terminal would act on it; and so are those that turn the direction of the text, which would have it read as what it is
/// not.
pub fn line_text(at_ms: i64, offset_ms: i64, level: Level, from: &str, text: &str) -> String {
    let shown = |c: char| {
        let acts = c.is_control() && c != '\t' || turns(c);
        if acts { '\u{fffd}' } else { c }
    };
    let mut line = written(at_ms.saturating_add(offset_ms), ' ');
    line.push_str(&format!(" {level} "));
    line.extend(from.chars().map(shown));
    line.push_str(": ");
    for (i, part) in text.replace("\r\n", "\n").split('\n').enumerate() {
        if i > 0 {
            line.push_str("\n    ");
        }
        line.extend(part.chars().map(shown));
    }
    line
}

/// Whether `c` turns the direction of the text about it (Unicode's Bidi_Control).
fn turns(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}
