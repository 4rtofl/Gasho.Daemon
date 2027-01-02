// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the person and the agent said in a session (sessions.messages, with the permission "session.read"), whole. From
// Claude Code's transcript here, by the rules ok read it with when it was JavaScript (turnsOf and readTail of
// Gasho.Plugins' ok), so that its texts are the same but for the tags around pasted text; from the other agents'
// conversations in daemon/said.rs.
use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use gasho_wasm_host::bindings::import::sessions;
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::core::Message;
use gasho_wasm_host::wasmtime::Result as Trap;
use gasho_wasm_host::wasmtime::component::Resource;
use serde_json::Value;

use super::imports::{PartCtx, PartState, SESSION_READ};
use crate::js;
use crate::transcript::unwrap_pasted;

/// How much of the end of a transcript is read: it can be hundreds of MB.
pub const TAIL_BYTES: u64 = 2 << 20;
/// The most messages given.
const MAX_MESSAGES: u32 = 50;
/// What Claude Code puts in a user's message that the person did not write: commands, their output, notices.
const NOT_TYPED: [&str; 5] = [
    "<command-",
    "<local-command-",
    "<task-notification",
    "<bash-",
    "<user-memory-input",
];
const REMINDER: (&str, &str) = ("<system-reminder>", "</system-reminder>");

/// The last `bytes` of a file, without the first line when it was cut.
pub fn read_tail(file: &Path, bytes: u64) -> std::io::Result<String> {
    let mut f = std::fs::File::open(file)?;
    let size = f.metadata()?.len();
    let start = size.saturating_sub(bytes);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(size - start).read_to_end(&mut buf)?;
    let from = match start {
        0 => 0,
        _ => buf.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1),
    };
    Ok(String::from_utf8_lossy(&buf[from..]).into_owned())
}

/// The first `bytes` of a file.
pub fn read_head(file: &Path, bytes: u64) -> std::io::Result<String> {
    let mut buf = Vec::new();
    std::fs::File::open(file)?.take(bytes).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// A line of JSON with U+FFFD for each half of a surrogate pair, which JavaScript reads and serde_json does not.
fn whole_pairs(line: &str) -> Cow<'_, str> {
    let b = line.as_bytes();
    let unit = |i: usize| {
        let hex = b.get(i..i + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
    };
    let mut out = String::new();
    let (mut done, mut i) = (0, 0);
    while i < b.len() {
        if b[i] != b'\\' {
            i += 1;
            continue;
        }
        match unit(i) {
            Some(0xD800..=0xDBFF) if matches!(unit(i + 6), Some(0xDC00..=0xDFFF)) => i += 12,
            Some(0xD800..=0xDFFF) => {
                out.push_str(&line[done..i]);
                out.push_str("\\ufffd");
                i += 6;
                done = i;
            }
            // The escaped character is ASCII.
            _ => i += 2,
        }
    }
    if done == 0 {
        return Cow::Borrowed(line);
    }
    out.push_str(&line[done..]);
    Cow::Owned(out)
}

fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn without_reminders(text: &str) -> String {
    let (open, close) = REMINDER;
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(open) {
        let Some(end) = rest[at..].find(close) else { break };
        out.push_str(&rest[..at]);
        rest = &rest[at + end + close.len()..];
    }
    out.push_str(rest);
    out
}

/// What the person typed and Claude's texts in a transcript (JSON lines), the oldest first. Left out: tool calls and
/// their results, thinking, subagents' messages, what Claude Code added (its tags around what the person pasted too),
/// and its "No response requested." on resuming a session (of the model "<synthetic>", as an error of the API is, which
/// stays).
pub fn of_transcript(jsonl: &str) -> Vec<Message> {
    joined(each_of_transcript(jsonl))
}

/// The same, with each text as it was said: not joined to what the same side said before it.
pub fn each_of_transcript(jsonl: &str) -> Vec<Message> {
    jsonl
        .split('\n')
        .filter(|l| l.contains("\"message\""))
        .filter_map(|line| {
            let m: Value = serde_json::from_str(&whole_pairs(line)).ok()?;
            let role = m["type"].as_str().filter(|t| matches!(*t, "user" | "assistant"))?;
            if m["isMeta"] == true || m["isSidechain"] == true {
                return None;
            }
            if m["message"]["model"] == "<synthetic>" && m["isApiErrorMessage"] != true {
                return None;
            }
            let text = without_reminders(&text_of(m["message"].get("content")));
            let text = js::trim(&text);
            if role == "user" && NOT_TYPED.iter().any(|t| text.starts_with(t)) {
                return None;
            }
            let text = if role == "user" {
                unwrap_pasted(text)
            } else {
                text.into()
            };
            Some(Message {
                id: m["uuid"].as_str().map(String::from),
                role: role.into(),
                text,
                at: m["timestamp"].as_str().and_then(time_of),
            })
        })
        .collect()
}

/// ms since the epoch of a time as the agents' records write it.
pub fn time_of(ts: &str) -> Option<u64> {
    u64::try_from(js::date_parse(ts)?).ok()
}

/// The texts one side said in a row as one message, with an empty line between them, and the id and the time of the
/// last that has one; those with nothing in them left out.
pub fn joined(said: impl IntoIterator<Item = Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::new();
    for mut m in said {
        let text = js::trim(&m.text);
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.role == m.role => {
                last.text.push_str("\n\n");
                last.text.push_str(text);
                last.id = m.id.or(last.id.take());
                last.at = m.at.or(last.at);
            }
            _ => {
                m.text = text.into();
                out.push(m);
            }
        }
    }
    out
}

/// The last `max` of them.
pub fn newest(mut said: Vec<Message>, max: usize) -> Vec<Message> {
    said.split_off(said.len().saturating_sub(max))
}

/// sessions.messages.
pub async fn messages(ctx: &PartCtx, id: &str, max: u32) -> Result<Vec<Message>, PluginError> {
    ctx.permitted(SESSION_READ)?;
    let max = max.min(MAX_MESSAGES) as usize;
    if max == 0 {
        return Ok(Vec::new());
    }
    let said = ctx.host.messages(id, max).await.map_err(PluginError::User)?;
    Ok(newest(said, max))
}

impl sessions::HostMessage for PartState {
    fn id(&mut self, m: Resource<Message>) -> Trap<Option<String>> {
        Ok(self.core.table.get(&m)?.id.clone())
    }
    fn role(&mut self, m: Resource<Message>) -> Trap<String> {
        Ok(self.core.table.get(&m)?.role.clone())
    }
    fn text(&mut self, m: Resource<Message>) -> Trap<String> {
        Ok(self.core.table.get(&m)?.text.clone())
    }
    fn at(&mut self, m: Resource<Message>) -> Trap<Option<u64>> {
        Ok(self.core.table.get(&m)?.at)
    }
    fn drop(&mut self, m: Resource<Message>) -> Trap<()> {
        self.core.table.delete(m)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
