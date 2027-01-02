// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The G2RUSL texts a session's agent passed through g2_check, and the cards of its replies: a reply places a text by
//! its ticket (`[g2:6tqf2d]`, a line of its own), and the app is sent the text with it.
//!
//! The texts come from the session's record alone, where the calls of g2_check are with what they were given: not from
//! what the MCP server was asked (another session's goes there as well), nor from a file. So a conversation opened
//! again, and a fork, have them as their record does. A text is checked again before it is sent.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use gasho_protocol::{ReplyCard, TranscriptBlock, TranscriptEntry, TranscriptEntryRole};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The texts kept of a session: the latest ones.
const MAX_TEXTS: usize = 200;
const MAX_KEPT: usize = 4 * 1024 * 1024;
/// The calls of g2_check not answered yet that are remembered.
const MAX_CALLS: usize = 50;
/// The cards of one text of a reply.
const MAX_PLACED: usize = 4;
/// The bytes of cards sent at once (a page, or what was appended).
const MAX_SENT: usize = 4 * 1024 * 1024;

/// The texts of a session, by their tickets.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Cards {
    /// The latest last.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    texts: IndexMap<String, String>,
    /// The calls of g2_check not answered yet: what each was given, once it is known.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    calls: IndexMap<String, Option<String>>,
}

/// The texts that some entries place, taken out of their session (`Cards::placed`), by their tickets.
#[derive(Debug, Default)]
pub struct Placed {
    texts: HashMap<String, String>,
}

/// Whether a tool, by its name in a record of Claude Code's form, is Gasho's g2_check.
pub fn is_check(name: &str) -> bool {
    name.strip_prefix("mcp__")
        .and_then(|n| n.strip_prefix(crate::mcp::SERVER_NAME))
        .and_then(|n| n.strip_prefix("__"))
        == Some(super::CHECK)
}

impl Cards {
    pub fn is_empty(&self) -> bool {
        self.texts.is_empty() && self.calls.is_empty()
    }

    /// g2_check was called (`id`) with `input`; an agent may tell the call before its input.
    pub fn called(&mut self, id: &str, input: Option<&Value>) {
        let source = input.and_then(|i| i.get("source")).and_then(Value::as_str);
        let known = self.calls.entry(id.into()).or_default();
        if let Some(s) = source.filter(|s| s.len() <= g2rusl::limits::SOURCE) {
            *known = Some(s.into());
        }
        if self.calls.len() > MAX_CALLS {
            self.calls.shift_remove_index(0);
        }
    }

    /// A tool's call ended: the text of one of g2_check that did not fail is the session's.
    pub fn answered(&mut self, id: &str, is_error: bool) {
        if let Some(Some(source)) = self.calls.shift_remove(id)
            && !is_error
        {
            self.add(source);
        }
    }

    /// Takes the text of a call that has ended.
    pub fn add(&mut self, source: String) {
        if source.len() > g2rusl::limits::SOURCE {
            return;
        }
        let ticket = g2rusl::ticket(&source);
        self.texts.shift_remove(&ticket);
        self.texts.insert(ticket, source);
        self.trim();
    }

    /// Takes the texts of an older part of the session's record: those known already stay the later ones.
    pub fn add_older(&mut self, older: Cards) {
        let newer = std::mem::replace(&mut self.texts, older.texts);
        for (ticket, source) in newer {
            self.texts.shift_remove(&ticket);
            self.texts.insert(ticket, source);
        }
        self.trim();
    }

    /// Leaves out the oldest past what is kept.
    fn trim(&mut self) {
        let mut bytes: usize = self.texts.values().map(String::len).sum();
        while self.texts.len() > MAX_TEXTS || bytes > MAX_KEPT {
            let Some((_, source)) = self.texts.shift_remove_index(0) else {
                break;
            };
            bytes -= source.len();
        }
    }

    /// The texts that `entries` place. Nothing is checked here: a session's manager asks this with its lock held, and
    /// attaches them (`Placed::attach`) without it.
    pub fn placed(&self, entries: &[TranscriptEntry]) -> Placed {
        let mut texts = HashMap::new();
        if self.texts.is_empty() {
            return Placed { texts };
        }
        for e in entries.iter().filter(|e| is_the_agents(e)) {
            for b in &e.blocks {
                let TranscriptBlock::Text { text, .. } = b else {
                    continue;
                };
                for ticket in tickets(text) {
                    if let Some(source) = self.texts.get(ticket) {
                        texts.entry(ticket.to_string()).or_insert_with(|| source.clone());
                    }
                }
            }
        }
        Placed { texts }
    }

    /// Puts the cards of the agent's texts into `entries`, about to be sent.
    pub fn attach(&self, entries: &mut [TranscriptEntry]) {
        self.placed(entries).attach(entries);
    }
}

/// Whether an entry is the agent's own words: only those have cards.
fn is_the_agents(e: &TranscriptEntry) -> bool {
    e.role == TranscriptEntryRole::Assistant && e.is_sidechain != Some(true)
}

impl Placed {
    /// The card of a ticket, its text checked again; none for a ticket the session has no text of.
    fn card(&self, ticket: &str) -> Option<ReplyCard> {
        let source = self.texts.get(ticket)?;
        Some(ReplyCard {
            ticket: ticket.into(),
            source: source.clone(),
            words: super::check::words(source)?.to_string(),
        })
    }

    /// Puts the cards into the entries they were looked for in. Past MAX_SENT, the older go without.
    pub fn attach(&self, entries: &mut [TranscriptEntry]) {
        if self.texts.is_empty() {
            return;
        }
        let mut left = MAX_SENT;
        for e in entries.iter_mut().rev().filter(|e| is_the_agents(e)) {
            for b in &mut e.blocks {
                let TranscriptBlock::Text { text, cards, .. } = b else {
                    continue;
                };
                let mut found = Vec::new();
                for ticket in tickets(text) {
                    if found.len() == MAX_PLACED {
                        break;
                    }
                    let Some(card) = self.card(ticket) else { continue };
                    let size = card.source.len() + card.words.len();
                    if size > left {
                        left = 0;
                        break;
                    }
                    left -= size;
                    found.push(card);
                }
                *cards = (!found.is_empty()).then_some(found);
            }
        }
    }
}

/// The order in which what is appended to a session is sent. Its cards are checked without the lock of the session's
/// manager, and its tasks append side by side: a place is taken with that lock held, so that what was appended after a
/// text still being checked waits for it.
#[derive(Debug, Default)]
pub struct Order {
    places: u64,
    line: Arc<Line>,
}

#[derive(Debug, Default)]
struct Line {
    /// The place whose turn it is.
    now: Mutex<u64>,
    moved: Condvar,
}

/// A place in an `Order`, kept until what has it is sent: the next one's turn comes when it is dropped.
#[derive(Debug)]
pub struct InOrder {
    place: u64,
    line: Arc<Line>,
}

impl Order {
    pub fn place(&mut self) -> InOrder {
        let place = self.places;
        self.places += 1;
        InOrder {
            place,
            line: self.line.clone(),
        }
    }
}

impl InOrder {
    /// Waits until all before it have been sent. Not to be asked with the manager's lock held: they take it.
    pub fn wait(&self) {
        let now = self.line.now.lock().unwrap_or_else(PoisonError::into_inner);
        let _now = self
            .line
            .moved
            .wait_while(now, |now| *now < self.place)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl Drop for InOrder {
    fn drop(&mut self) {
        self.wait();
        *self.line.now.lock().unwrap_or_else(PoisonError::into_inner) = self.place + 1;
        self.line.moved.notify_all();
    }
}

/// The tickets a text places, each once, in order: `[g2:6tqf2d]` alone on its line, outside fenced code.
pub fn tickets(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    if !text.contains("[g2:") {
        return out;
    }
    let mut seen = HashSet::new();
    // The fence that is open: its mark, and how long it is.
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let line = line.trim();
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'));
        let long = mark.map_or(0, |m| line.chars().take_while(|c| *c == m).count());
        match (fence, mark) {
            (Some((m, n)), Some(c)) if c == m && long >= n && line.chars().count() == long => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            // A line of backticks closed in itself (```foo```) is code in a sentence, as CommonMark has it.
            (None, Some(c)) if long >= 3 && !(c == '`' && line[long..].contains('`')) => {
                fence = Some((c, long));
                continue;
            }
            _ => {}
        }
        let ticket = line
            .strip_prefix("[g2:")
            .and_then(|l| l.strip_suffix(']'))
            .filter(|t| t.len() == 6 && t.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()));
        if let Some(t) = ticket
            && seen.insert(t)
        {
            out.push(t);
        }
    }
    out
}

/// An entry of the agent's, for the tests.
#[cfg(test)]
pub(crate) fn assistant_for_tests(blocks: Vec<TranscriptBlock>) -> TranscriptEntry {
    let mut e: TranscriptEntry =
        serde_json::from_value(serde_json::json!({ "uuid": "a", "role": "assistant", "blocks": [] }))
            .expect("an entry");
    e.blocks = blocks;
    e
}
