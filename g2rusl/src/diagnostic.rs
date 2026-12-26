// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What `check` tells the agent about its text: where, what and how to mend it.
use std::borrow::Cow;

use serde::Serialize;

use crate::limits::{DIAGNOSTICS, PROBLEMS};
use crate::program::Program;
use crate::syntax::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The text cannot be used.
    Error,
    /// It can, but the card would be better otherwise.
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub level: Level,
    /// "S…" the syntax, "T…" names and types, "D…" the rules of use. A code never changes its meaning.
    pub code: &'static str,
    /// From 1.
    pub line: u32,
    /// In characters, from 1.
    pub column: u32,
    /// In characters: what to underline.
    pub length: u32,
    pub message: String,
    /// The line it is in (a part of a long one).
    pub excerpt: String,
    /// Where `excerpt` starts in the line, in characters from 0.
    pub excerpt_from: u32,
    /// How to mend it.
    pub hint: String,
}

/// What `check` found. `program` is there when nothing is an error.
#[derive(Clone, Debug)]
pub struct Checked {
    pub program: Option<Program>,
    /// The errors first, each level in the order of the text.
    pub diagnostics: Vec<Diagnostic>,
}

impl Checked {
    /// The diagnostics as the agent reads them: the line, a mark under the place, and how to mend it.
    pub fn report(&self) -> String {
        self.diagnostics
            .iter()
            .map(Diagnostic::report)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The characters of a message or a hint: the text's own words may be in it.
const MESSAGE: usize = 400;

/// At most `most` characters of `text`, with "…" where there are more.
pub(crate) fn clipped(text: &str, most: usize) -> Cow<'_, str> {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]).into(),
        None => text.into(),
    }
}

/// Whether a character takes the width of two.
pub(crate) fn wide(c: char) -> bool {
    u32::from(c) > 0xff
}

impl Diagnostic {
    pub fn report(&self) -> String {
        let level = match self.level {
            Level::Error => "誤り",
            Level::Warning => "警告",
        };
        let before = (self.column.saturating_sub(1)).saturating_sub(self.excerpt_from) as usize;
        let space: String = self
            .excerpt
            .chars()
            .take(before)
            .map(|c| {
                if c == '\t' {
                    '\t'
                } else if wide(c) {
                    '　'
                } else {
                    ' '
                }
            })
            .collect();
        let under: String = self
            .excerpt
            .chars()
            .skip(before)
            .take(self.length.clamp(1, 40) as usize)
            .map(|c| if wide(c) { "＾" } else { "^" })
            .collect();
        let under = if under.is_empty() { "^".into() } else { under };
        format!(
            "{level} {} {}:{} {}\n{:>5} | {}\n      | {space}{under}\n  直し方：{}",
            self.code, self.line, self.column, self.message, self.line, self.excerpt, self.hint
        )
    }
}

/// A diagnostic before its line and column are known.
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    pub level: Level,
    pub code: &'static str,
    pub span: Span,
    pub message: String,
    pub hint: String,
}

impl Problem {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) -> Problem {
        Problem {
            level: Level::Error,
            code,
            span,
            message: clipped(&message.into(), MESSAGE).into_owned(),
            hint: clipped(&hint.into(), MESSAGE).into_owned(),
        }
    }

    pub fn warning(code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) -> Problem {
        Problem {
            level: Level::Warning,
            ..Problem::error(code, span, message, hint)
        }
    }

    pub fn hinted(self, hint: &str) -> Problem {
        Problem {
            hint: clipped(hint, MESSAGE).into_owned(),
            ..self
        }
    }

    /// Whether it says the same of the same place.
    fn is(&self, other: &Problem) -> bool {
        self.code == other.code && self.span.at == other.span.at && self.message == other.message
    }

    /// With its place in `source`. A place outside of it is its end.
    pub fn locate(&self, source: &str) -> Diagnostic {
        // Up to this many characters of a line, from a little before the place.
        const WIDTH: usize = 160;
        const BEFORE: usize = 60;
        let mut at = (self.span.at as usize).min(source.len());
        while !source.is_char_boundary(at) {
            at -= 1;
        }
        let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = source[at..].find('\n').map_or(source.len(), |i| at + i);
        let mut until = (at + self.span.len as usize).min(end);
        while !source.is_char_boundary(until) {
            until -= 1;
        }
        let column = source[start..at].chars().count();
        let line = source[start..end].trim_end_matches('\r');
        let from = if line.chars().count() <= WIDTH {
            0
        } else {
            column.saturating_sub(BEFORE)
        };
        Diagnostic {
            level: self.level,
            code: self.code,
            line: 1 + source[..start].matches('\n').count() as u32,
            column: 1 + column as u32,
            length: (source[at..until.max(at)].chars().count() as u32).max(1),
            message: self.message.clone(),
            excerpt: line.chars().skip(from).take(WIDTH).collect(),
            excerpt_from: from as u32,
            hint: self.hint.clone(),
        }
    }
}

/// Whether a problem is to be added: once, and a text wrong all over has more than anyone reads. The warnings leave
/// room for the errors, so that a text with an error always has one.
pub(crate) fn keeps(problems: &[Problem], problem: &Problem) -> bool {
    let most = match problem.level {
        Level::Error => 2 * PROBLEMS,
        Level::Warning => PROBLEMS,
    };
    problems.len() < most && !problems.iter().any(|p| p.is(problem))
}

/// Adds a problem that `keeps` takes.
pub(crate) fn add(problems: &mut Vec<Problem>, problem: Problem) {
    if keeps(problems, &problem) {
        problems.push(problem);
    }
}

/// The diagnostics of a text's problems: each once, the errors first, and no more than DIAGNOSTICS.
pub(crate) fn locate_all(source: &str, mut problems: Vec<Problem>) -> Vec<Diagnostic> {
    problems.sort_by_key(|p| (p.level, p.span.at));
    let mut kept: Vec<Problem> = Vec::new();
    for p in problems {
        if kept.len() >= DIAGNOSTICS {
            break;
        }
        if !kept.iter().any(|k| k.is(&p)) {
            kept.push(p);
        }
    }
    kept.iter().map(|p| p.locate(source)).collect()
}

#[cfg(test)]
thread_local! {
    /// The names `near` has compared, for the tests of what the checks may take.
    pub(crate) static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The name of `all` nearest to `name`, if one is near enough to be what was meant.
pub(crate) fn near<'a>(name: &str, all: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    // A name this long is no slip of a known one, and comparing it would take long.
    const LONGEST: usize = 40;
    let long = |name: &str| name.chars().nth(LONGEST).is_some();
    if long(name) {
        return None;
    }
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let mut best = None;
    let mut least = 3;
    for candidate in all.into_iter().filter(|c| !long(c)) {
        let other: Vec<char> = candidate.to_lowercase().chars().collect();
        #[cfg(test)]
        COMPARED.with(|c| c.set(c.get() + 1));
        let d = distance(&name, &other);
        // Of a short name, all of it would be "near": at least half of it is to be the same.
        if d < least && d * 2 <= name.len().max(other.len()) {
            least = d;
            best = Some(candidate);
        }
    }
    best
}

fn distance(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = diagonal + usize::from(x != y);
            diagonal = row[j + 1];
            row[j + 1] = cost.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// "〜 のことですか", or `otherwise`.
pub(crate) fn perhaps<'a>(name: &str, all: impl IntoIterator<Item = &'a str>, otherwise: impl Into<String>) -> String {
    near(name, all).map_or_else(|| otherwise.into(), |n| format!("{n} のことですか"))
}
