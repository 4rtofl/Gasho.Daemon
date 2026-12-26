// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What g2_check says of a G2RUSL text: the crate's check, then the check of the figures in it (visuals.rs), whose
//! contents the crate leaves unchecked. A figure is checked as the card shows it first, and what is wrong in it is told
//! at its line and column in the text, as the crate tells the rest.
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use g2rusl::tree::Part;
use g2rusl::{Diagnostic, Github, Level, Live, Now, Program, Session, Tree};
use indexmap::IndexMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::util::clip;
use crate::visuals;

/// The words of a card are cut to this many characters where they are told (ReplyCard::words, and g2_check's answer).
pub const MAX_WORDS: usize = 4000;
/// What is told of the figures of a text at most: one wrong shape can be wrong in every item.
const MAX_FIGURE_ISSUES: usize = 20;
/// The texts whose words are remembered: the latest ones.
const MAX_REMEMBERED: usize = 512;
/// The codes of what is wrong in a figure, beside the crate's ("S…", "T…", "D…").
const FIGURE_ERROR: &str = "F01";
const FIGURE_WARNING: &str = "F02";

/// A text that can be placed.
#[derive(Clone, Debug, PartialEq)]
pub struct Passed {
    /// What a reply places it by (g2::placed).
    pub ticket: String,
    /// What the card shows first, in words.
    pub words: String,
    /// The warnings.
    pub found: Vec<Diagnostic>,
}

/// Checks a text; else what is wrong in it, the errors first.
pub fn check(source: &str) -> Result<Passed, Vec<Diagnostic>> {
    let checked = g2rusl::check(source);
    let mut found = checked.diagnostics;
    let Some(program) = checked.program else {
        return Err(found);
    };
    let first = match program.run(&mut program.start(), &Now::default()) {
        Ok(tree) => tree,
        Err(stopped) => return Err(vec![*stopped]),
    };
    found.extend(figures(&program, &first));
    found.sort_by_key(|d| d.level);
    if found.iter().any(|d| d.level == Level::Error) {
        return Err(found);
    }
    Ok(Passed {
        ticket: g2rusl::ticket(source),
        words: clip(&g2rusl::describe(&first), MAX_WORDS),
        found,
    })
}

/// What the texts checked since gasho-daemon started say, by what they are: None for one that does not pass.
type Remembered = IndexMap<[u8; 32], Option<Arc<str>>>;

fn all_remembered() -> MutexGuard<'static, Remembered> {
    static ALL: LazyLock<Mutex<Remembered>> = LazyLock::new(Mutex::default);
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key_of(source: &str) -> [u8; 32] {
    Sha256::digest(source.as_bytes()).into()
}

/// What `words` has found of a text, if it has been asked.
#[cfg(test)]
pub(crate) fn remembered(source: &str) -> Option<Option<Arc<str>>> {
    all_remembered().get(&key_of(source)).cloned()
}

/// What the card of a text shows first, in words; None for one that does not pass. What a text gets depends on nothing
/// but itself, so it is checked once for all the sessions that place it. A check takes a while: not to be asked with
/// the lock of what others wait for.
pub fn words(source: &str) -> Option<Arc<str>> {
    let key = key_of(source);
    if let Some(known) = all_remembered().get(&key) {
        return known.clone();
    }
    let found = check(source).ok().map(|p| Arc::from(p.words));
    let mut all = all_remembered();
    if all.len() >= MAX_REMEMBERED {
        all.shift_remove_index(0);
    }
    all.entry(key).or_insert(found).clone()
}

/// What is wrong in the figures of a text. One with something live is looked at as if it had been read: until then
/// what it gives is empty, which a figure of it would only be told to be wrong for.
fn figures(program: &Program, first: &Tree) -> Vec<Diagnostic> {
    let lives = program.lives();
    let read;
    let tree = if lives.is_empty() {
        first
    } else {
        match program.run(&mut program.start(), &as_read(&lives)) {
            Ok(t) => {
                read = t;
                &read
            }
            Err(_) => first,
        }
    };
    let source = program.source();
    let shown: Vec<&Value> = tree
        .nodes
        .iter()
        .filter_map(|n| match &n.part {
            Part::Figure(json) => Some(json),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for (i, json) in shown.iter().enumerate() {
        let component = json["component"].as_str().unwrap_or_default();
        let mut result = visuals::check_visual(&json.to_string(), true);
        // The crate tells of a missing source, and looks at the card's too; the card has the title.
        let alone = matches!(tree.root().map(|n| &n.part), Some(Part::Figure(_)));
        result
            .warnings
            .retain(|w| w.path != "source" && (alone || w.path != "title"));
        if result.errors.is_empty() && result.warnings.is_empty() {
            continue;
        }
        let nth = shown[..i].iter().filter(|j| j["component"] == component).count();
        let (name, tag) = place_of(source, component, nth);
        let issues = result
            .errors
            .iter()
            .map(|e| (Level::Error, FIGURE_ERROR, e))
            .chain(result.warnings.iter().map(|w| (Level::Warning, FIGURE_WARNING, w)));
        for (level, code, issue) in issues {
            if out.len() >= MAX_FIGURE_ISSUES {
                return out;
            }
            let field = issue.path.split(['.', '[']).next().unwrap_or_default();
            let (at, length) = tag
                .and_then(|t| attribute_of(source, t + 1 + name.len(), field))
                .map_or((tag.unwrap_or(0), name.len() + 1), |at| (at, field.len()));
            let place = if issue.path.is_empty() {
                name.to_string()
            } else {
                format!("{name} の {}", issue.path)
            };
            let hint = crate::g2::guide::figure_of(name)
                .map_or_else(String::new, |e| format!("{name} の形は {}", clip(e.shape, 300)));
            out.push(located(
                source,
                at,
                length,
                level,
                code,
                format!("{place}：{}", issue.message),
                hint,
            ));
        }
    }
    out
}

/// What the app may come to know of these: enough for a figure of it to have its values.
fn as_read(lives: &[Live]) -> Now {
    let mut now = Now::default();
    for live in lives {
        match live {
            Live::Github(which) => {
                let pull = Github {
                    state: Some("open".into()),
                    title: Some("題".into()),
                    draft: Some(false),
                    url: Some("https://github.com/o/r/pull/1".into()),
                    comments: Some(1.0),
                    additions: Some(1.0),
                    deletions: Some(1.0),
                    changed_files: Some(1.0),
                    checks: Some("pending".into()),
                    checks_done: Some(1.0),
                    checks_total: Some(2.0),
                };
                now.github.insert(which.clone(), pull);
            }
            Live::Session => {
                now.session = Some(Session {
                    state: Some("busy".into()),
                    title: Some("題".into()),
                    model: Some("モデル".into()),
                    step: Some("工程".into()),
                    steps_done: Some(1.0),
                    steps_total: Some(2.0),
                });
            }
        }
    }
    now
}

/// The part's name of a gasho-ui component, and where the `nth` tag of it starts in the text (the last one, for a
/// figure that a repetition or a function draws more than once).
fn place_of<'a>(source: &str, component: &'a str, nth: usize) -> (&'a str, Option<usize>) {
    let name = g2rusl::catalog::PARTS
        .iter()
        .map(|p| p.name)
        .find(|n| super::guide::figure_of(n).is_some_and(|e| e.id == component))
        .unwrap_or(component);
    let comments = comments(source);
    let mut last = None;
    let tag = format!("<{name}");
    let tags = source.match_indices(&tag).filter(|(at, t)| {
        let whole = !source[at + t.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        whole && !comments.iter().any(|c| c.contains(at))
    });
    for (i, (at, _)) in tags.enumerate() {
        last = Some(at);
        if i == nth {
            break;
        }
    }
    (name, last)
}

/// Where the comments are: `/* … */`, and lines that are `// …`.
fn comments(source: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = source[from..].find("/*").map(|i| from + i) {
        let end = source[start + 2..].find("*/").map_or(source.len(), |i| start + i + 4);
        out.push(start..end);
        from = end;
    }
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        if line.trim_start().starts_with("//") {
            out.push(at..at + line.len());
        }
        at += line.len();
    }
    out
}

/// Where the attribute `name` of a tag is, whose attributes start at `from`. The text has passed the crate's check:
/// its strings, comments and braces are closed.
fn attribute_of(source: &str, from: usize, name: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if let Some(after) = after_comment(bytes, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'>' | b'/' => return None,
            b'"' | b'\'' => i = after_text(bytes, i),
            b'{' => i = after_braces(bytes, i),
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if &source[start..i] == name {
                    return Some(start);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// The place after a string that starts at `at` with its quote.
fn after_text(bytes: &[u8], at: usize) -> usize {
    let quote = bytes[at];
    let mut i = at + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'$' if quote == b'`' && bytes.get(i + 1) == Some(&b'{') => i = after_braces(bytes, i + 1),
            b if b == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

/// The place after the comment that starts at `at`; None when none does.
fn after_comment(bytes: &[u8], at: usize) -> Option<usize> {
    let rest = &bytes[at..];
    let length = if rest.starts_with(b"//") {
        rest.iter().position(|b| *b == b'\n')
    } else if rest.starts_with(b"/*") {
        rest[2..].windows(2).position(|w| w == b"*/").map(|i| 2 + i + 2)
    } else {
        return None;
    };
    Some(length.map_or(bytes.len(), |n| at + n))
}

/// The place after the `}` of the `{` at `at`.
fn after_braces(bytes: &[u8], at: usize) -> usize {
    let mut deep = 0usize;
    let mut i = at;
    while i < bytes.len() {
        if let Some(after) = after_comment(bytes, i) {
            i = after;
            continue;
        }
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                i = after_text(bytes, i);
                continue;
            }
            b'{' => deep += 1,
            b'}' => {
                deep -= 1;
                if deep == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// A diagnostic at a place of the text, as the crate makes one: its line and column, and a part of that line.
fn located(
    source: &str,
    at: usize,
    length: usize,
    level: Level,
    code: &'static str,
    message: String,
    hint: String,
) -> Diagnostic {
    const WIDTH: usize = 160;
    const BEFORE: usize = 60;
    let start = source[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = source[start..].lines().next().unwrap_or_default();
    let column = source[start..at].chars().count();
    let from = if line.chars().count() <= WIDTH {
        0
    } else {
        column.saturating_sub(BEFORE)
    };
    Diagnostic {
        level,
        code,
        line: 1 + source[..start].matches('\n').count() as u32,
        column: 1 + column as u32,
        length: length.max(1) as u32,
        message,
        excerpt: line.chars().skip(from).take(WIDTH).collect(),
        excerpt_from: from as u32,
        hint,
    }
}

fn reports(found: &[Diagnostic]) -> String {
    found.iter().map(Diagnostic::report).collect::<Vec<_>>().join("\n")
}

/// What g2_check answers: the text, and the same for a program (structuredContent).
pub fn answer(source: &str) -> (String, Value) {
    match check(source) {
        Ok(passed) => {
            let warned = if passed.found.is_empty() {
                "置けます。".to_string()
            } else {
                format!(
                    "置けますが、警告が {} 件あります。直せるものは直して、もう一度通します。\n\n{}",
                    passed.found.len(),
                    reports(&passed.found)
                )
            };
            let text = format!(
                "{warned}\n\n返答には、次の 1 行だけを、そのまま置きます（文は書きません）。\n\n{}\n\nカードを出せない画面には、次の文が出ます。\n\n{}",
                super::placed(&passed.ticket),
                passed.words
            );
            let told = json!({
                "ok": true, "ticket": passed.ticket, "words": passed.words, "diagnostics": passed.found,
            });
            (text, told)
        }
        Err(found) => {
            let errors = found.iter().filter(|d| d.level == Level::Error).count();
            let text = format!(
                "置けません。誤りが {errors} 件あります。直して、もう一度通します。\n\n{}",
                reports(&found)
            );
            (text, json!({ "ok": false, "diagnostics": found }))
        }
    }
}
