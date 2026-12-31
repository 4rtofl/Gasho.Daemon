// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the person and the agent said in a session, whole, for the components of plugins (sessions.messages of plugin
// API 2.1): from the end of Claude Code's transcript (wasm_plugins/messages.rs), and from the conversations of the
// other agents as gasho-daemon has them, a page at a time from the end. Tools, thinking, subagents, commands run after
// "!" and their output, and what gasho-daemon says itself in a conversation are left out.
use std::sync::Arc;

use gasho_protocol::{TranscriptBlock, TranscriptEntry, TranscriptEntryRole};
use gasho_wasm_host::core::Message;
use serde_json::Value;

use super::Daemon;
use crate::antigravity::said_by_person;
use crate::codex_map::{turn_error, was_cut};
use crate::orchestration::handoff::last_steps;
use crate::orchestration::limits::claude_error;
use crate::wasm_plugins::NO_SESSION;
use crate::wasm_plugins::messages::{
    TAIL_BYTES, each_of_transcript, joined, of_transcript, read_head, read_tail, time_of,
};

/// How many entries of a conversation are looked at at a time.
const PAGE: i64 = 200;
/// How many times that, from the end, the last steps of a session are looked for in.
const STEP_PAGES: usize = 20;

fn not_read(e: impl std::fmt::Display) -> String {
    format!("セッションの会話を読めませんでした：{e}")
}

/// The message an entry of a conversation is, when it is the person's or the agent's.
fn message_of(e: &TranscriptEntry) -> Option<Message> {
    if e.is_sidechain == Some(true) || e.compaction.is_some() {
        return None;
    }
    let role = match e.role {
        TranscriptEntryRole::Assistant => "assistant",
        // The mark of an interrupted turn is no message of the person's.
        TranscriptEntryRole::User if e.interrupted != Some(true) && said_by_person(e) => "user",
        _ => return None,
    };
    let texts: Vec<&str> = e
        .blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    (!texts.is_empty()).then(|| Message {
        id: Some(e.uuid.clone()),
        role: role.into(),
        text: texts.join("\n"),
        at: e.ts.as_deref().and_then(time_of),
    })
}

/// Whether a conversation ends with a turn that was cut: marked as interrupted, with nothing said since.
fn ends_cut(entries: &[TranscriptEntry]) -> bool {
    let is_mark = |e: &TranscriptEntry| e.interrupted == Some(true);
    let last = entries.iter().rfind(|e| is_mark(e) || message_of(e).is_some());
    last.is_some_and(is_mark)
}

/// The error that a conversation ends with: that of its last turn, with nothing said since.
fn ends_with_error(entries: &[TranscriptEntry]) -> Option<&str> {
    let last = entries
        .iter()
        .rfind(|e| turn_error(e).is_some() || message_of(e).is_some())?;
    turn_error(last)
}

impl Daemon {
    /// Whether the last turn of the session `id` was cut: the person stopped it, or its agent stopped with gasho-daemon.
    /// Not told of Claude Code's sessions.
    pub(super) async fn was_turn_cut(self: &Arc<Self>, id: &str) -> bool {
        let (entries, ..) = match self.acp_of(id) {
            Some(acp) => acp.read_page(id, None, PAGE).await,
            None => self.codex.page(id, None, PAGE).await,
        };
        ends_cut(&entries)
    }

    /// The error that the last turn of the session `id` ended with, in words.
    pub(super) async fn turn_error(self: &Arc<Self>, id: &str) -> Option<String> {
        if self.codex.has(id) || self.acp_has(id) {
            let (entries, _) = self.page_before(id, None).await.ok()?;
            return ends_with_error(&entries).map(String::from);
        }
        let error = self.claude_error(id).await?;
        let text = error.pointer("/message/content/0/text").and_then(Value::as_str);
        text.map(String::from)
    }

    /// The error that the transcript of the session `id` of Claude Code ends with (claude_error).
    pub(super) async fn claude_error(self: &Arc<Self>, id: &str) -> Option<Value> {
        let file = self.transcript_file(id).await?;
        let tail = tokio::task::spawn_blocking(move || read_tail(&file, TAIL_BYTES)).await;
        claude_error(&tail.ok()?.ok()?)
    }

    /// The end of what was said in a session, the oldest first: `max` messages, or more, or all there are.
    pub(crate) async fn said_in(self: &Arc<Self>, id: &str, max: usize) -> Result<Vec<Message>, String> {
        self.each_said_in(id, max).await.map(joined)
    }

    /// The same, with each message as it was said: not joined to what the same side said before it.
    pub(super) async fn each_said_in(self: &Arc<Self>, id: &str, max: usize) -> Result<Vec<Message>, String> {
        if self.codex.has(id) || self.acp_has(id) {
            return self.said_in_pages(id, max).await;
        }
        if !self.state.lock().unwrap().tracked.contains_key(id) {
            return Err(NO_SESSION.into());
        }
        // Claude Code writes it on the first message.
        let Some(file) = self.transcript_file(id).await else {
            return Ok(Vec::new());
        };
        tokio::task::spawn_blocking(move || read_tail(&file, TAIL_BYTES).map(|t| each_of_transcript(&t)))
            .await
            .map_err(not_read)?
            .map_err(not_read)
    }

    /// The first message of the person's in a session.
    pub(super) async fn said_first(self: &Arc<Self>, id: &str) -> Option<String> {
        let said = if self.codex.has(id) || self.acp_has(id) {
            let (entries, _) = self.page_before(id, Some(PAGE)).await.ok()?;
            joined(entries.iter().filter_map(message_of))
        } else {
            let file = self.transcript_file(id).await?;
            let start = tokio::task::spawn_blocking(move || read_head(&file, TAIL_BYTES)).await;
            of_transcript(&start.ok()?.ok()?)
        };
        said.into_iter().find(|m| m.role == "user").map(|m| m.text)
    }

    /// The steps that a session wrote last (set_steps), as the call's input has them.
    pub(super) async fn steps_in(self: &Arc<Self>, id: &str) -> Option<Value> {
        let mut before = None;
        for _ in 0..STEP_PAGES {
            let (entries, start) = self.page_before(id, before).await.ok()?;
            if let Some(steps) = last_steps(&entries) {
                return Some(steps);
            }
            if start == 0 {
                break;
            }
            before = Some(start);
        }
        None
    }

    /// The entries of a session's conversation just before the entry `before` (its last ones without it), and where they
    /// start.
    async fn page_before(
        self: &Arc<Self>,
        id: &str,
        before: Option<i64>,
    ) -> Result<(Vec<TranscriptEntry>, i64), String> {
        let (entries, start, _, error) = match self.acp_of(id) {
            Some(acp) => acp.read_page(id, before, PAGE).await,
            None if self.codex.has(id) => self.codex.page(id, before, PAGE).await,
            None => self.transcript_page(id, before, PAGE).await,
        };
        match error {
            Some(e) => Err(not_read(e)),
            None => Ok((entries, start)),
        }
    }

    async fn said_in_pages(self: &Arc<Self>, id: &str, max: usize) -> Result<Vec<Message>, String> {
        let mut said: Vec<Message> = Vec::new();
        let mut before = None;
        loop {
            let (entries, start) = self.page_before(id, before).await?;
            said.splice(0..0, entries.iter().filter_map(message_of));
            // One message more than asked: the first of them is then whole.
            if start == 0 || joined(said.iter().cloned()).len() > max {
                break;
            }
            before = Some(start);
        }
        if self.codex.has(id) {
            let cut: Vec<String> = said
                .iter()
                .filter(|m| was_cut(&m.text))
                .filter_map(|m| m.id.clone())
                .collect();
            if !cut.is_empty() {
                let mut whole = self.codex.whole_texts(id, &cut).await.map_err(not_read)?;
                for m in &mut said {
                    if let Some(text) = m.id.as_ref().and_then(|id| whole.remove(id)) {
                        m.text = text;
                    }
                }
            }
        }
        Ok(said)
    }
}

#[cfg(test)]
mod tests;
