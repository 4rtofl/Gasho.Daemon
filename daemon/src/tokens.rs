// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tokens a session has used (tokens.ts), from Claude Code's transcripts: the session's own and its subagents'
// (kept beside it in <project>/<sessionId>/subagents/, workflows included). Every reply records its usage; a reply
// written as several records (one per content block) repeats the same usage, so each reply (its message id) counts
// once.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gasho_protocol::{Int, TokenUsage};
use indexmap::IndexMap;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::js::date_parse;
use crate::token_days::token_day_of;

pub const HOUR: i64 = 3_600_000;
/// Hours of use kept per session: the home screen compares the last 24 hours with the 24 before.
pub const TOKEN_HOURS: i64 = 48;
/// Bytes read from one file per update; the rest is read the next time.
const READ_MAX: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: i64,
    pub output: i64,
    pub cache_write: i64,
    pub cache_read: i64,
}

impl Usage {
    pub fn add(&mut self, u: &Usage, sign: i64) {
        self.input += sign * u.input;
        self.output += sign * u.output;
        self.cache_write += sign * u.cache_write;
        self.cache_read += sign * u.cache_read;
    }

    pub fn sum(&self) -> i64 {
        self.input + self.output + self.cache_write + self.cache_read
    }

    pub fn wire(&self) -> TokenUsage {
        TokenUsage {
            input: Int(self.input),
            output: Int(self.output),
            cache_write: Int(self.cache_write),
            cache_read: Int(self.cache_read),
        }
    }
}

/// The usage a transcript line records (a reply of Claude).
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub id: String,
    pub at: i64,
    pub usage: Usage,
    /// The line is a copy of a reply made before /branch moved the conversation to this transcript (Claude Code marks
    /// these with forkedFrom).
    pub copied: bool,
}

/// Whether a value is what JavaScript takes as true.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// The usage a transcript line records (a reply of Claude), or None.
pub fn usage_of_line(line: &str) -> Option<Reply> {
    // Most lines record no usage; skip them before parsing.
    if !line.contains("\"usage\"") {
        return None;
    }
    let r: Value = serde_json::from_str(line).ok()?;
    let message = r.get("message")?;
    let u = message.get("usage").filter(|u| truthy(Some(u)))?;
    let id = message.get("id")?.as_str()?;
    if r.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let n = |k: &str| -> i64 {
        u.get(k)
            .filter(|v| v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
            .and_then(Int::from_json)
            .map_or(0, |i| i.0)
    };
    Some(Reply {
        id: id.into(),
        at: r
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(date_parse)
            .unwrap_or(0),
        usage: Usage {
            input: n("input_tokens"),
            output: n("output_tokens"),
            cache_write: n("cache_creation_input_tokens"),
            cache_read: n("cache_read_input_tokens"),
        },
        copied: truthy(r.get("forkedFrom")),
    })
}

/// The .jsonl files under `dir` (any depth); none when it does not exist.
async fn transcripts_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&d).await else {
            continue;
        };
        while let Ok(Some(e)) = rd.next_entry().await {
            let path = e.path();
            if e.file_type().await.is_ok_and(|t| t.is_dir()) {
                todo.push(path.clone());
            }
            if path.to_string_lossy().ends_with(".jsonl") {
                out.push(path);
            }
        }
    }
    out
}

struct Counted {
    hour: i64,
    day: String,
    day_tokens: i64,
    usage: Usage,
}

#[derive(Default)]
struct Read {
    offset: u64,
    rest: Vec<u8>,
}

/// Counts the tokens of one session; `update` reads what was written since the last call. `since` (ms): replies made
/// before it are not counted. A fork's transcript starts with a copy of the conversation it was forked from, with the
/// replies' times and usage; those tokens were used by that session, not by the fork. After /branch the same process
/// goes on in a new transcript that starts with such a copy: the session still shows them as its own, but the days
/// leave them out, as the days of the id they were made under already hold them.
pub struct TokenCounter {
    transcript: PathBuf,
    since: i64,
    replies: HashMap<String, Counted>,
    total: Usage,
    by_hour: HashMap<i64, Usage>,
    by_day: IndexMap<String, i64>,
    files: HashMap<PathBuf, Read>,
    unread: bool,
}

impl TokenCounter {
    pub fn new(transcript: PathBuf, since: Option<i64>) -> Self {
        TokenCounter {
            transcript,
            since: since.unwrap_or(0),
            replies: HashMap::new(),
            total: Usage::default(),
            by_hour: HashMap::new(),
            by_day: IndexMap::new(),
            files: HashMap::new(),
            unread: false,
        }
    }

    /// Reads the session's transcript and its subagents' from where the last call stopped; whether anything changed.
    /// One read at a time: the caller holds the counter for the whole read.
    pub async fn update(&mut self) -> bool {
        let name = self
            .transcript
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = name.strip_suffix(".jsonl").unwrap_or(&name);
        let subagents = self.transcript.with_file_name(stem).join("subagents");
        let mut changed = false;
        self.unread = false;
        let mut files = vec![self.transcript.clone()];
        files.extend(transcripts_in(&subagents).await);
        for file in files {
            if self.read(&file).await {
                changed = true;
            }
        }
        changed
    }

    async fn read(&mut self, file: &Path) -> bool {
        let mut known = self.files.remove(file).unwrap_or_default();
        let changed = self.read_on(file, &mut known).await;
        self.files.insert(file.to_path_buf(), known);
        changed
    }

    async fn read_on(&mut self, file: &Path, known: &mut Read) -> bool {
        let Ok(mut fh) = tokio::fs::File::open(file).await else {
            return false;
        };
        let Ok(size) = fh.metadata().await.map(|m| m.len()) else {
            return false;
        };
        if size < known.offset {
            // Rewritten: what was counted from it stays counted (replies are counted by id), and it is read again.
            known.offset = 0;
            known.rest.clear();
        }
        if size == known.offset {
            return false;
        }
        let want = (size - known.offset).min(READ_MAX);
        let mut chunk = Vec::new();
        if fh.seek(std::io::SeekFrom::Start(known.offset)).await.is_err()
            || fh.take(want).read_to_end(&mut chunk).await.is_err()
        {
            return false;
        }
        known.offset += chunk.len() as u64;
        if known.offset < size {
            self.unread = true;
        }
        // Only whole lines: the rest (with a character split between reads) waits for the next read.
        let mut data = std::mem::take(&mut known.rest);
        data.extend_from_slice(&chunk);
        let complete = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        known.rest = data[complete..].to_vec();
        let mut changed = false;
        for line in String::from_utf8_lossy(&data[..complete]).split('\n') {
            if let Some(reply) = usage_of_line(line)
                && reply.at >= self.since
                && self.count(reply)
            {
                changed = true;
            }
        }
        changed
    }

    /// Counts a reply, replacing what an earlier record of the same reply counted.
    fn count(&mut self, r: Reply) -> bool {
        let hour = r.at.div_euclid(HOUR) * HOUR;
        let day = token_day_of(r.at);
        let day_tokens = if r.copied { 0 } else { r.usage.sum() };
        if let Some(before) = self.replies.get(&r.id) {
            if before.hour == hour && before.day == day && before.day_tokens == day_tokens && before.usage == r.usage {
                return false;
            }
            let (bh, bd, bt, bu) = (before.hour, before.day.clone(), before.day_tokens, before.usage);
            self.total.add(&bu, -1);
            if let Some(h) = self.by_hour.get_mut(&bh) {
                h.add(&bu, -1);
            }
            *self.by_day.entry(bd).or_insert(0) -= bt;
        }
        self.replies.insert(
            r.id,
            Counted {
                hour,
                day: day.clone(),
                day_tokens,
                usage: r.usage,
            },
        );
        self.total.add(&r.usage, 1);
        *self.by_day.entry(day).or_insert(0) += day_tokens;
        self.by_hour.entry(hour).or_default().add(&r.usage, 1);
        true
    }

    pub fn totals(&self) -> Usage {
        self.total
    }

    /// Whether the last update reached the end of every file: until then, the days add up to less than they will.
    pub fn complete(&self) -> bool {
        !self.unread
    }

    /// The tokens used per day (Japan Standard Time); days without use are left out.
    pub fn days(&self) -> IndexMap<String, i64> {
        self.by_day
            .iter()
            .filter(|(_, t)| **t > 0)
            .map(|(d, t)| (d.clone(), *t))
            .collect()
    }

    /// The use per hour over the last TOKEN_HOURS hours, oldest first; hours without use are left out.
    pub fn hours(&self, now: i64) -> Vec<(i64, Usage)> {
        let since = now.div_euclid(HOUR) * HOUR - (TOKEN_HOURS - 1) * HOUR;
        let mut out: Vec<(i64, Usage)> = self
            .by_hour
            .iter()
            .filter(|(h, u)| **h >= since && u.sum() > 0)
            .map(|(h, u)| (*h, *u))
            .collect();
        out.sort_by_key(|(h, _)| *h);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token_days::TokenDays;
    use serde_json::json;

    fn reply(id: &str, at: &str, usage: Value, extra: &str) -> String {
        let r = json!({"type": "assistant", "timestamp": at, "message": {"id": id, "model": "claude-opus-5-5", "usage": usage, "content": [{"type": "text", "text": format!("はい{extra}")}]}});
        format!("{r}\n")
    }

    fn u(input: i64, output: i64, cache_write: i64, cache_read: i64) -> Value {
        json!({"input_tokens": input, "output_tokens": output, "cache_creation_input_tokens": cache_write, "cache_read_input_tokens": cache_read})
    }

    fn at(s: &str) -> i64 {
        date_parse(s).unwrap()
    }

    fn days(c: &TokenCounter) -> Vec<(String, i64)> {
        c.days().into_iter().collect()
    }

    fn append(file: &Path, data: &[u8]) {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(file)
            .unwrap()
            .write_all(data)
            .unwrap();
    }

    #[test]
    fn usage_of_a_line() {
        let line = reply("m1", "2026-11-12T10:15:00Z", u(2, 738, 3101, 45541), "");
        assert_eq!(
            usage_of_line(line.trim()),
            Some(Reply {
                id: "m1".into(),
                at: at("2026-11-12T10:15:00Z"),
                usage: Usage {
                    input: 2,
                    output: 738,
                    cache_write: 3101,
                    cache_read: 45541
                },
                copied: false,
            })
        );
        assert_eq!(
            usage_of_line(&json!({"type": "user", "message": {"usage": {}}}).to_string()),
            None
        );
        assert_eq!(usage_of_line(r#"{"type":"assistant","usage": broken"#), None);
    }

    #[tokio::test]
    async fn once_per_reply_across_subagents_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("s1.jsonl");
        let workflow = dir.path().join("s1/subagents/workflows/wf_1");
        std::fs::create_dir_all(&workflow).unwrap();
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-12T10:15:00Z", u(1, 10, 100, 1000), "")
                + &reply("m1", "2026-11-12T10:15:01Z", u(1, 10, 100, 1000), ""),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("s1/subagents/agent-a.jsonl"),
            reply("a1", "2026-11-12T11:00:00Z", u(2, 20, 0, 0), ""),
        )
        .unwrap();
        std::fs::write(
            workflow.join("agent-b.jsonl"),
            reply("b1", "2026-11-12T11:30:00Z", u(3, 30, 0, 300), ""),
        )
        .unwrap();
        let mut c = TokenCounter::new(transcript.clone(), None);
        assert!(c.update().await);
        assert_eq!(
            c.totals(),
            Usage {
                input: 6,
                output: 60,
                cache_write: 100,
                cache_read: 1300
            }
        );
        assert!(!c.update().await);
        // A reply written in two pieces, split inside a character, counts once the line is whole.
        let more = reply("m2", "2026-11-12T12:05:00Z", u(4, 40, 0, 0), "（続き）").into_bytes();
        let cut = more.windows(3).position(|w| w == "続".as_bytes()).unwrap() + 1;
        append(&transcript, &more[..cut]);
        c.update().await;
        assert_eq!(c.totals().output, 60);
        append(&transcript, &more[cut..]);
        assert!(c.update().await);
        assert_eq!(c.totals().output, 100);
        let hours: Vec<(String, i64)> = c
            .hours(at("2026-11-12T12:30:00Z"))
            .into_iter()
            .map(|(h, x)| (crate::util::iso_time(h)[11..16].to_string(), x.output))
            .collect();
        assert_eq!(
            hours,
            [("10:00".into(), 10), ("11:00".into(), 50), ("12:00".into(), 40)]
        );
        assert!(c.hours(at("2026-11-15T00:00:00Z")).is_empty());
    }

    // tokens.test.ts:68
    #[tokio::test]
    async fn counts_at_once_read_on_from_where_the_transcript_was_and_miss_none_of_what_is_written_after() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("s1.jsonl");
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-18T02:00:00Z", json!({"output_tokens": 1}), ""),
        )
        .unwrap();
        // The daemon holds a counter as here (conversation.rs), so the counts asked at once take turns.
        let c = std::sync::Arc::new(tokio::sync::Mutex::new(TokenCounter::new(transcript.clone(), None)));
        futures_util::future::join_all((0..10).map(|_| {
            let c = c.clone();
            async move { c.lock().await.update().await }
        }))
        .await;
        // A reply written after is longer than they could have moved the offset on (else the file seems rewritten and
        // is read again from the start).
        append(
            &transcript,
            (reply(
                "m2",
                "2026-11-18T02:01:00Z",
                json!({"output_tokens": 10}),
                &"、".repeat(1000),
            ) + &reply("m3", "2026-11-18T02:02:00Z", json!({"output_tokens": 100}), ""))
                .as_bytes(),
        );
        let mut c = c.lock().await;
        c.update().await;
        assert_eq!(c.totals().output, 111);
    }

    #[tokio::test]
    async fn a_fork_leaves_out_what_it_copied() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("fork.jsonl");
        let x = u(1, 10, 0, 100);
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-13T09:00:00Z", x.clone(), "")
                + &reply("m2", "2026-11-13T09:30:00Z", x.clone(), "")
                + &reply("m3", "2026-11-13T10:05:00Z", x, ""),
        )
        .unwrap();
        let mut fork = TokenCounter::new(transcript.clone(), Some(at("2026-11-13T10:00:00Z")));
        fork.update().await;
        assert_eq!(
            fork.totals(),
            Usage {
                input: 1,
                output: 10,
                cache_write: 0,
                cache_read: 100
            }
        );
        let mut whole = TokenCounter::new(transcript, None);
        whole.update().await;
        assert_eq!(whole.totals().output, 30);
    }

    #[tokio::test]
    async fn days_end_at_midnight_in_japan() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("s1.jsonl");
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-17T14:59:59Z", u(10, 1, 2, 3), "")
                + &reply("m2", "2026-11-17T15:00:00Z", u(20, 1, 2, 3), "")
                + &reply("m2", "2026-11-17T15:00:00Z", u(20, 1, 2, 3), ""),
        )
        .unwrap();
        let mut c = TokenCounter::new(transcript, None);
        c.update().await;
        assert_eq!(days(&c), [("2026-11-17".into(), 16), ("2026-11-18".into(), 26)]);
        assert!(c.complete());
    }

    #[tokio::test]
    async fn a_later_record_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("s1.jsonl");
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-18T01:00:00Z", json!({"input_tokens": 5}), ""),
        )
        .unwrap();
        let mut c = TokenCounter::new(transcript.clone(), None);
        c.update().await;
        append(
            &transcript,
            reply(
                "m1",
                "2026-11-18T01:00:00Z",
                json!({"input_tokens": 5, "output_tokens": 7}),
                "",
            )
            .as_bytes(),
        );
        c.update().await;
        assert_eq!(days(&c), [("2026-11-18".into(), 12)]);
    }

    #[tokio::test]
    async fn a_forks_days_and_branch() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("fork.jsonl");
        std::fs::write(
            &transcript,
            reply("m1", "2026-11-16T01:00:00Z", json!({"input_tokens": 100}), "")
                + &reply("m2", "2026-11-18T01:00:00Z", json!({"input_tokens": 3}), ""),
        )
        .unwrap();
        let mut c = TokenCounter::new(transcript, Some(at("2026-11-17T00:00:00Z")));
        c.update().await;
        assert_eq!(days(&c), [("2026-11-18".into(), 3)]);

        // After /branch, the days leave out the replies copied from before it.
        let before = dir.path().join("before.jsonl");
        let after = dir.path().join("after.jsonl");
        let first = reply("m1", "2026-11-18T01:00:00Z", json!({"input_tokens": 1100}), "");
        let mut copy: Value = serde_json::from_str(&first).unwrap();
        copy["forkedFrom"] = json!({"sessionId": "before", "messageUuid": "u1"});
        std::fs::write(&before, &first).unwrap();
        std::fs::write(
            &after,
            format!("{copy}\n") + &reply("m2", "2026-11-18T01:05:00Z", json!({"input_tokens": 1100}), ""),
        )
        .unwrap();
        let mut a = TokenCounter::new(before, None);
        let mut b = TokenCounter::new(after, None);
        a.update().await;
        b.update().await;
        assert_eq!(days(&a), [("2026-11-18".into(), 1100)]);
        assert_eq!(days(&b), [("2026-11-18".into(), 1100)]);
        assert_eq!(b.totals().input, 2200);
        let now = at("2026-11-18T03:00:00Z");
        let mut d = TokenDays::new("/nonexistent/token-days.json".into());
        d.record("before", &a.days(), now);
        d.record("after", &b.days(), now);
        let all: Vec<(String, i64)> = d.all(now).into_iter().map(|t| (t.0.0, t.0.1.0)).collect();
        assert_eq!(all, [("2026-11-18".into(), 2200)]);
    }
}
