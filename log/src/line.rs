// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::fmt;

use serde_json::Value;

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
