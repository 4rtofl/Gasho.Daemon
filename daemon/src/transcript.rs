// Reads Claude Code transcripts (~/.claude/projects/<dir>/<sessionId>.jsonl), as transcript.ts does. The format is
// internal to Claude Code, so unknown records are ignored rather than rejected. Also the background work a transcript
// says Claude started (BackgroundTasks, and mayRun of sessions.ts), and where a session's transcript is
// (findTranscript of sessions.ts).
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gasho_protocol::{
    BackgroundTask, BackgroundTaskKind, EffortLevel, Int, PrLink, SentFiles, TranscriptBlock, TranscriptEntry,
    TranscriptEntryCompaction, TranscriptEntryRole,
};
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::js::{self, is_space, is_word, utf16_index};
use crate::media::{SEND_FILE_TOOL, sent_files};
use crate::util::{clip, input_summary, str_of};

/// What Claude and the person wrote is sent whole: an answer with diagrams and tables runs to 9,000 characters, and a
/// message sent from Gasho to 20,000. The limit only stops a runaway text: the screen loads 80 entries at a time, and
/// 80 texts this long still fit in the WebSocket's 16 MB.
const MAX_TEXT: usize = 40000;
const MAX_TOOL: usize = 2000;
/// A compaction's summary is long (10,000 to 25,000 characters) and is read only when its fold is opened.
const MAX_SUMMARY: usize = 40000;
/// /rename (alias /name) and what it printed: the name shows in the session's header, so neither is shown in the chat.
const RENAME_COMMANDS: [&str; 2] = ["rename", "name"];
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn effort_of(s: &str) -> Option<EffortLevel> {
    Some(match s {
        "low" => EffortLevel::Low,
        "medium" => EffortLevel::Medium,
        "high" => EffortLevel::High,
        "xhigh" => EffortLevel::Xhigh,
        "max" => EffortLevel::Max,
        _ => return None,
    })
}

/// "claude-opus-5-5" → "Opus 5.5". Other names are returned as they are.
pub fn model_label(id: &str) -> String {
    let parse = || -> Option<String> {
        let rest = id.strip_prefix("claude-")?;
        let family_len = rest.bytes().take_while(u8::is_ascii_lowercase).count();
        let (family, rest) = rest.split_at(family_len);
        let rest = rest.strip_prefix('-')?;
        let major_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        if family.is_empty() || major_len == 0 {
            return None;
        }
        let (major, rest) = rest.split_at(major_len);
        let minor = rest
            .strip_prefix('-')
            .map(|r| &r[..r.bytes().take_while(u8::is_ascii_digit).count()])
            .filter(|m| !m.is_empty());
        let mut name = family[..1].to_uppercase() + &family[1..];
        name.push(' ');
        name.push_str(major);
        if let Some(minor) = minor {
            name.push('.');
            name.push_str(minor);
        }
        Some(name)
    };
    parse().unwrap_or_else(|| id.to_string())
}

/// `baseModel` of hibernate.ts: "Opus 4.6 (1M context)" → "Opus 4.6" (`/\s*\(.*\)\s*$/` removed).
pub fn base_model(name: &str) -> String {
    for (i, c) in name.char_indices() {
        if c != '(' {
            continue;
        }
        // `.*\)` cannot cross a line; after the ")" only blanks to the end.
        let after = &name[i + 1..];
        let line = &after[..after.find('\n').unwrap_or(after.len())];
        let closes = line
            .char_indices()
            .any(|(j, c)| c == ')' && after[j + 1..].chars().all(is_space));
        if closes {
            let start = name[..i].trim_end_matches(is_space).len();
            return name[..start].to_string();
        }
    }
    name.to_string()
}

/// `^\s*(?:<command-message>[\s\S]*?</command-message>\s*)?<command-name>([\s\S]*?)</command-name>`: the command's
/// name, as written.
fn command_name(content: &str) -> Option<&str> {
    fn name_at(s: &str) -> Option<&str> {
        let rest = s.strip_prefix("<command-name>")?;
        rest.find("</command-name>").map(|end| &rest[..end])
    }
    let s = js::trim_start(content);
    if let Some(rest) = s.strip_prefix("<command-message>") {
        let mut from = 0;
        while let Some(at) = rest[from..].find("</command-message>") {
            let after = js::trim_start(&rest[from + at + "</command-message>".len()..]);
            if let Some(n) = name_at(after) {
                return Some(n);
            }
            from += at + 1;
        }
    }
    name_at(s)
}

/// `<command-args>([\s\S]*?)</command-args>`.
fn command_args(content: &str) -> Option<&str> {
    let start = content.find("<command-args>")? + "<command-args>".len();
    let rest = &content[start..];
    rest.find("</command-args>").map(|end| &rest[..end])
}

/// `^\s*<local-command-(stdout|stderr)>([\s\S]*?)</local-command-\1>\s*$`: what a slash command printed.
fn command_output(content: &str) -> Option<&str> {
    let s = js::trim_end(js::trim_start(content));
    for tag in ["stdout", "stderr"] {
        let open = format!("<local-command-{tag}>");
        let close = format!("</local-command-{tag}>");
        if let Some(rest) = s.strip_prefix(open.as_str())
            && let Some(inner) = rest.strip_suffix(close.as_str())
        {
            // The lazy group stops at the first closing tag followed by blanks only: the last one here.
            return Some(inner);
        }
    }
    None
}

/// `Set model to `?([^`\n]+?)`?(?: and saved| for this session|$)`.
fn model_set(text: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = text[from..].find("Set model to ") {
        let start = from + at + "Set model to ".len();
        let rest = text[start..].strip_prefix('`').unwrap_or(&text[start..]);
        let ends_at = rest.char_indices().map(|(i, _)| i).skip(1).chain([rest.len()]);
        for end in ends_at.filter(|e| *e > 0) {
            let taken = &rest[..end];
            if taken.contains(['`', '\n']) {
                break;
            }
            let after = &rest[end..];
            let after_tick = after.strip_prefix('`');
            let ends = |a: &str| a.is_empty() || a.starts_with(" and saved") || a.starts_with(" for this session");
            if after_tick.is_some_and(ends) || ends(after) {
                return Some(taken);
            }
        }
        from = start;
    }
    None
}

/// `(?:Set effort level to|Effort stays|with) `?(low|medium|high|xhigh|max)`?`, without regard to case.
fn effort_set(text: &str) -> Option<EffortLevel> {
    let lower = text.to_ascii_lowercase();
    for (i, _) in lower.char_indices() {
        let rest = &lower[i..];
        let Some(after) = ["set effort level to", "effort stays", "with"]
            .iter()
            .find_map(|p| rest.strip_prefix(p))
            .and_then(|a| a.strip_prefix(' '))
        else {
            continue;
        };
        let after = after.strip_prefix('`').unwrap_or(after);
        if let Some(word) = ["low", "medium", "high", "xhigh", "max"]
            .iter()
            .find(|w| after.starts_with(**w))
        {
            return effort_of(word);
        }
    }
    None
}

/// `^Ultracode (on|off)\b`, without regard to case.
fn ultracode_set(text: &str) -> Option<bool> {
    let head = text.get(..10)?;
    if !head.eq_ignore_ascii_case("ultracode ") {
        return None;
    }
    let rest = &text[10..];
    for (word, on) in [("on", true), ("off", false)] {
        if rest.len() >= word.len()
            && rest[..word.len()].eq_ignore_ascii_case(word)
            && !rest[word.len()..].chars().next().is_some_and(is_word)
        {
            return Some(on);
        }
    }
    None
}

/// A slash command (such as /model) or what it printed, as a short note; None for other text. Claude Code records
/// these as user messages or as system records; "" for those not shown. A model switch also updates the session's
/// model.
fn command_note(content: &str, meta: &mut TranscriptMeta) -> Option<String> {
    if let Some(name) = command_name(content).filter(|n| !n.is_empty()) {
        let name = js::trim(name);
        if RENAME_COMMANDS.contains(&name.strip_prefix('/').unwrap_or(name)) {
            return Some(String::new());
        }
        let args = command_args(content).map(js::trim).unwrap_or("");
        return Some(js::trim(&format!("{name} {args}")).to_string());
    }
    let output = command_output(content)?;
    let text = js::trim(output);
    if text.starts_with("Session renamed to:") || text.starts_with("Session is named:") {
        return Some(String::new());
    }
    let model = model_set(text);
    if let Some(m) = model {
        let m = js::trim(m).to_string();
        meta.model = Some(m.clone());
        meta.named_model = Some(m);
    }
    if model.is_some() && text.contains("for this session only") {
        meta.session_switches = Some(meta.session_switches.unwrap_or(0) + 1);
    }
    if let Some(effort) = effort_set(text) {
        meta.effort = Some(effort);
    }
    if let Some(on) = ultracode_set(text) {
        meta.ultracode = Some(on);
    }
    Some(text.to_string())
}

/// The end of the tag `<name` with what may follow it (`(?:\s[^>]*)?>`) at the start of `s`: where it ends.
fn tag_end(s: &str, name: &str) -> Option<usize> {
    let rest = s.strip_prefix(name)?;
    let after = name.len();
    if rest.starts_with('>') {
        return Some(after + 1);
    }
    let c = rest.chars().next().filter(|c| is_space(*c))?;
    let more = &rest[c.len_utf8()..];
    more.find('>').map(|gt| after + c.len_utf8() + gt + 1)
}

/// Removes Claude Code's wrapper around pasted text, keeping the text.
pub fn unwrap_pasted(text: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    'scan: while let Some(at) = text[i..].find("<pasted_content") {
        let open = i + at;
        let Some(len) = tag_end(&text[open..], "<pasted_content") else {
            out.push_str(&text[i..open + 1]);
            i = open + 1;
            continue;
        };
        let mut start = open + len;
        if text[start..].starts_with('\n') {
            start += 1;
        }
        let mut from = start;
        while let Some(c) = text[from..].find("</pasted_content") {
            let close = from + c;
            if let Some(clen) = tag_end(&text[close..], "</pasted_content") {
                let end = if close > start && text.as_bytes()[close - 1] == b'\n' {
                    close - 1
                } else {
                    close
                };
                out.push_str(&text[i..open]);
                out.push_str(&text[start..end]);
                i = close + clen;
                continue 'scan;
            }
            from = close + 1;
        }
        out.push_str(&text[i..open + 1]);
        i = open + 1;
    }
    out.push_str(&text[i..]);
    out.trim_matches('\n').to_string()
}

/// The line before the summary of a compaction, and the start of the lines for the model after it.
const SUMMARY_HEAD: &str = "\nSummary:\n";
const SUMMARY_TAIL: &str = "\n\nIf you need specific details from before compaction";

/// The summary Claude Code wrote at a compaction, without the lines around it that are meant for the model. Text of
/// another shape is kept whole. The summary may quote these lines, so the last of the lines after it counts, and the
/// line before it only near the start. A <summary> tag the model left around it is dropped too.
pub fn compact_summary_text(raw: &str) -> String {
    let body = match raw.find(SUMMARY_HEAD) {
        Some(head) if utf16_index(raw, head) < 2000 => &raw[head + SUMMARY_HEAD.len()..],
        _ => raw,
    };
    let body = match body.rfind(SUMMARY_TAIL) {
        Some(tail) => &body[..tail],
        None => body,
    };
    let t = js::trim(body);
    let t = match t.strip_prefix("<summary>") {
        Some(r) => js::trim_start(r),
        None => t,
    };
    match t.strip_suffix("</summary>") {
        Some(r) => js::trim_end(r).to_string(),
        None => t.to_string(),
    }
}

/// Claude's question while the transcript has no answer to it (see TranscriptMeta::question).
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // Read by the parts that answer questions (#4).
pub struct Question {
    pub tool_use_id: String,
    pub input: Map<String, Value>,
    pub at: Option<i64>,
}

/// A tool call without a result yet (see TranscriptMeta::open_calls).
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)] // Read by the parts that answer permission dialogs (#4).
pub struct OpenCall {
    pub tool_use_id: String,
    pub name: String,
    pub input: Map<String, Value>,
    pub at: Option<i64>,
    /// The folder Claude was in when it made the call: its permission dialog shows paths from there.
    pub cwd: Option<String>,
}

/// Session facts collected from transcript records.
#[derive(Debug, Default)]
pub struct TranscriptMeta {
    pub title: Option<String>,
    /// The name given with /rename or --name (`custom-title`; the last one counts).
    pub custom_title: Option<String>,
    pub git_branch: Option<String>,
    pub pr_links: Vec<PrLink>,
    pub cost_usd: Option<f64>,
    pub bridge_session_id: Option<String>,
    pub last_activity_at: Option<i64>,
    /// "Opus 5.5": the model of the latest reply or model switch.
    pub model: Option<String>,
    /// The model as Claude Code last named it in full ("Opus 4.6 (1M context)"), which a reply's record does not.
    /// Dropped once a reply comes from another model.
    pub named_model: Option<String>,
    /// The effort level of the latest reply or effort change, and ultracode after /effort ultracode on|off.
    pub effort: Option<EffortLevel>,
    pub ultracode: Option<bool>,
    /// When Claude last scheduled work to run later in its process (CronCreate, ScheduleWakeup).
    pub scheduled_at: Option<i64>,
    /// How many times the transcript says the model was switched for this session only.
    pub session_switches: Option<i64>,
    /// Claude's latest question (AskUserQuestion) while the transcript has no answer to it. Cleared by the call's
    /// result or by a new message from the person.
    pub question: Option<Question>,
    /// Claude's tool calls that the transcript has no result for yet, oldest first (the main conversation's only).
    pub open_calls: Option<Vec<OpenCall>>,
    /// Work Claude started in the background (see BackgroundTasks).
    pub background: BackgroundTasks,
    /// The images and videos Claude sent to the person (SendUserFile), by their absolute paths, the latest last: the
    /// only files the Gasho screen may read to show them (media.get).
    pub sent_files: Option<IndexSet<String>>,
}

/// How many open calls are kept: a turn that leaves more open is not waiting on a dialog for the oldest.
const MAX_OPEN_CALLS: usize = 20;
/// How many of the files Claude sent are remembered: the latest ones, which the conversation shows.
const MAX_SENT_FILES: usize = 2000;
const MAX_CAPTION: usize = 2000;

/// The files a call of SendUserFile sent to the person (a relative path is from the folder Claude worked in, `cwd`),
/// to show them as they are, or None for a call of another shape. Its images and videos are remembered as the latest
/// the conversation sent (see TranscriptMeta::sent_files).
fn sent_of(input: Option<&Value>, cwd: Option<&str>, meta: &mut TranscriptMeta) -> Option<SentFiles> {
    let files = sent_files(input, cwd)?;
    let remembered = meta.sent_files.get_or_insert_with(IndexSet::new);
    for f in &files {
        if f.kind == gasho_protocol::SentFileKind::File {
            continue;
        }
        remembered.shift_remove(&f.path);
        remembered.insert(f.path.clone());
    }
    while remembered.len() > MAX_SENT_FILES {
        remembered.shift_remove_index(0);
    }
    let input = input.and_then(Value::as_object);
    let caption = input
        .and_then(|i| str_of(i.get("caption")))
        .map(js::trim)
        .filter(|t| !t.is_empty());
    let attach = input.and_then(|i| i.get("display")).and_then(Value::as_str) == Some("attach");
    Some(SentFiles {
        files,
        caption: caption.map(|t| clip(t, MAX_CAPTION)),
        attach: attach.then_some(true),
    })
}

/// The text of a message record, without its tools' results.
fn message_text(rec: &Value) -> String {
    match rec.get("message").and_then(|m| m.get("content")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    match b.get("text") {
                        None | Some(Value::Null) => String::new(),
                        Some(t) => js::string_of(t),
                    }
                } else {
                    String::new()
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The tools whose calls can start work that runs in the background, and what that work is.
fn background_kind(tool: &str) -> Option<BackgroundTaskKind> {
    Some(match tool {
        "Bash" | "PowerShell" => BackgroundTaskKind::Shell,
        "Monitor" => BackgroundTaskKind::Monitor,
        "Agent" | "Task" => BackgroundTaskKind::Agent,
        "Workflow" => BackgroundTaskKind::Workflow,
        _ => return None,
    })
}
/// Tools that stop background work by its id: TaskStop, and KillShell and KillBash before it.
const STOP_TOOLS: [&str; 3] = ["TaskStop", "KillShell", "KillBash"];

/// `[\w-]+` at the start of `s`.
fn id_at(s: &str) -> Option<&str> {
    let n = s.chars().take_while(|c| is_word(*c) || *c == '-').count();
    (n > 0).then(|| &s[..n])
}

/// The id that the result of a call names, for a record whose result Claude Code did not keep apart.
fn started_id(kind: BackgroundTaskKind, text: &str) -> Option<&str> {
    match kind {
        BackgroundTaskKind::Shell => {
            let rest = text.strip_prefix("Command ")?;
            [
                "running in background with ID: ",
                "was manually backgrounded by user with ID: ",
                "was moved to the background (ID: ",
            ]
            .iter()
            .find_map(|p| rest.strip_prefix(p))
            .and_then(id_at)
        }
        BackgroundTaskKind::Monitor => id_at(text.strip_prefix("Monitor started (task ")?),
        BackgroundTaskKind::Agent => {
            let rest = text.strip_prefix("Async agent launched")?;
            let mut from = 0;
            while let Some(at) = rest[from..].find("agentId: ") {
                let i = from + at;
                // \b before "agentId": the text before it ends with "launched" when it comes at once.
                let boundary = i > 0 && !rest[..i].ends_with(is_word);
                if boundary && let Some(id) = id_at(&rest[i + "agentId: ".len()..]) {
                    return Some(id);
                }
                from = i + 1;
            }
            None
        }
        BackgroundTaskKind::Workflow => id_at(text.strip_prefix("Workflow launched in background. Task ID: ")?),
        BackgroundTaskKind::Unrecognized => None,
    }
}

/// `<task-notification>[\s\S]*?</task-notification>`: each notice, by where it is.
fn notices_in(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find("<task-notification>") {
        let start = i + at;
        let Some(end) = text[start..].find("</task-notification>") else {
            break;
        };
        let end = start + end + "</task-notification>".len();
        out.push((start, end));
        i = end;
    }
    out
}

/// What is between `<tag>` and the first `</tag>` after it.
fn inner<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)? + open.len();
    s[start..].find(close).map(|end| &s[start..start + end])
}

/// Claude Code's notices about background work, recorded as user messages: what each says (its summary) as a note,
/// and the rest of the text, which the person wrote. A text without notices comes back as it is.
pub fn split_notices(text: &str) -> (Vec<String>, String) {
    if !text.contains("<task-notification>") {
        return (Vec::new(), text.to_string());
    }
    let mut notes = Vec::new();
    let mut rest = String::new();
    let mut i = 0;
    for (start, end) in notices_in(text) {
        let notice = &text[start..end];
        let summary = inner(notice, "<summary>", "</summary>").map(js::trim).unwrap_or("");
        notes.push(if summary.is_empty() {
            "Background task notification".into()
        } else {
            summary.to_string()
        });
        rest.push_str(&text[i..start]);
        i = end;
    }
    rest.push_str(&text[i..]);
    (notes, js::trim(&rest).to_string())
}

/// `<task-id>\s*([^<\s]+)\s*</task-id>`.
fn task_id(notice: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = notice[from..].find("<task-id>") {
        let start = from + at + "<task-id>".len();
        let rest = js::trim_start(&notice[start..]);
        let n = rest.find(|c: char| c == '<' || is_space(c)).unwrap_or(rest.len());
        if n > 0 && js::trim_start(&rest[n..]).starts_with("</task-id>") {
            return Some(&rest[..n]);
        }
        from = start;
    }
    None
}

/// `<status>\s*(?:completed|failed|killed|stopped)\s*</status>`.
fn task_ended(notice: &str) -> bool {
    let mut from = 0;
    while let Some(at) = notice[from..].find("<status>") {
        let start = from + at + "<status>".len();
        let rest = js::trim_start(&notice[start..]);
        if let Some(after) = ["completed", "failed", "killed", "stopped"]
            .iter()
            .find_map(|w| rest.strip_prefix(w))
            && js::trim_start(after).starts_with("</status>")
        {
            return true;
        }
        from = start;
    }
    false
}

/// The ids of ended work that are remembered: a notice can be recorded before the result that started the work.
const MAX_ENDED: usize = 1000;
const MAX_TASK_TITLE: usize = 200;
const MAX_TASK_COMMAND: usize = 1000;

/// The first line of a text, clipped; None when it has none.
fn first_line(v: Option<&Value>, max: usize) -> Option<String> {
    let s = v?.as_str()?;
    let t = js::trim(s);
    let line = js::trim(t.split('\n').next().unwrap_or(""));
    (!line.is_empty()).then(|| clip(line, max))
}

#[derive(Debug, Clone)]
struct Call {
    name: String,
    input: Map<String, Value>,
    at: Option<i64>,
}

/// Work that Claude started in the background, followed through the transcript: the tool call that can start some
/// (Bash or PowerShell with `run_in_background`, or moved there later; Monitor; Agent; Workflow), its result that
/// names the work it started, and Claude Code's notice when that work has ended (or the result of a TaskStop for it).
/// Work whose end is not recorded may still run; whether it does is Claude Code's to say (see may_run).
#[derive(Debug, Default)]
pub struct BackgroundTasks {
    started: IndexMap<String, BackgroundTask>,
    calls: HashMap<String, Call>,
    ended: IndexSet<String>,
}

impl BackgroundTasks {
    /// What was started and has no end recorded, in the order it started.
    pub fn list(&self) -> Vec<BackgroundTask> {
        self.started.values().cloned().collect()
    }

    /// A call of Claude's tools (main conversation only).
    fn call(&mut self, id: Option<&str>, name: &str, input: Option<&Value>, at: Option<i64>) {
        let Some(id) = id.filter(|i| !i.is_empty()) else { return };
        if background_kind(name).is_none() && !STOP_TOOLS.contains(&name) {
            return;
        }
        let input = match input {
            Some(Value::Object(o)) => o.clone(),
            _ => Map::new(),
        };
        self.calls.insert(
            id.to_string(),
            Call {
                name: name.into(),
                input,
                at,
            },
        );
    }

    /// The result of a call: `kept` is what Claude Code kept about it (the record's `toolUseResult`, when the record
    /// holds only this result), `text` what Claude read.
    fn result(&mut self, tool_use_id: Option<&str>, kept: Option<&Value>, text: &str, is_error: bool, at: Option<i64>) {
        let Some(tool_use_id) = tool_use_id.filter(|i| !i.is_empty()) else {
            return;
        };
        let Some(call) = self.calls.remove(tool_use_id) else {
            return;
        };
        if is_error {
            return;
        }
        let empty = Map::new();
        let (r, r_empty) = match kept {
            Some(Value::Object(o)) => (o, o.is_empty()),
            Some(Value::Array(a)) => (&empty, a.is_empty()),
            _ => (&empty, true),
        };
        let s = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
        if STOP_TOOLS.contains(&call.name.as_str()) {
            let id = s(&call.input, "task_id")
                .or_else(|| s(&call.input, "shell_id"))
                .or_else(|| s(r, "task_id"));
            if let Some(id) = id.filter(|i| !i.is_empty()) {
                self.end(&id);
            }
            return;
        }
        let Some(kind) = background_kind(&call.name) else {
            return;
        };
        let mut id = match kind {
            BackgroundTaskKind::Shell => s(r, "backgroundTaskId"),
            BackgroundTaskKind::Agent => {
                if r.get("status").and_then(Value::as_str) == Some("async_launched") {
                    s(r, "agentId")
                } else {
                    None
                }
            }
            _ => s(r, "taskId"),
        };
        if id.as_deref().is_none_or(str::is_empty) && r_empty {
            id = started_id(kind, js::trim(text)).map(str::to_string);
        }
        let Some(id) = id.filter(|i| !i.is_empty()) else { return };
        if self.ended.contains(&id) {
            return;
        }
        let input = &call.input;
        let command = if matches!(kind, BackgroundTaskKind::Shell | BackgroundTaskKind::Monitor) {
            first_command(input)
        } else {
            None
        };
        let title = first_line(input.get("description"), MAX_TASK_TITLE)
            .or_else(|| {
                if kind == BackgroundTaskKind::Workflow {
                    workflow_name(input)
                } else {
                    None
                }
            })
            .or_else(|| {
                first_line(
                    command.as_ref().map(|c| Value::String(c.clone())).as_ref(),
                    MAX_TASK_TITLE,
                )
            })
            .or_else(|| first_line(input.get("subagent_type"), MAX_TASK_TITLE))
            .unwrap_or_else(|| call.name.clone());
        let started_at = call.at.or(at);
        self.started.insert(
            id.clone(),
            BackgroundTask {
                id,
                kind,
                title,
                command,
                started_at: started_at.map(Int),
            },
        );
    }

    /// Takes as ended the work that `running` says no longer runs (see may_run).
    pub fn settle(&mut self, running: impl Fn(&BackgroundTask) -> bool) {
        let ended: Vec<String> = self
            .started
            .values()
            .filter(|t| !running(t))
            .map(|t| t.id.clone())
            .collect();
        for id in ended {
            self.end(&id);
        }
    }

    /// A text that may hold Claude Code's notices about background work (a queued or delivered message).
    fn notices(&mut self, text: &str) {
        if !text.contains("<task-notification>") {
            return;
        }
        for (start, end) in notices_in(text) {
            let notice = &text[start..end];
            if let Some(id) = task_id(notice)
                && task_ended(notice)
            {
                self.end(id);
            }
        }
    }

    fn end(&mut self, id: &str) {
        self.started.shift_remove(id);
        self.ended.insert(id.to_string());
        if self.ended.len() > MAX_ENDED {
            self.ended.shift_remove_index(0);
        }
    }
}

/// The command a shell or a monitor runs (a monitor can watch a WebSocket instead).
fn first_command(input: &Map<String, Value>) -> Option<String> {
    if let Some(c) = input.get("command").and_then(Value::as_str)
        && !js::trim(c).is_empty()
    {
        return Some(clip(js::trim(c), MAX_TASK_COMMAND));
    }
    let ws = input.get("ws").and_then(|w| w.get("url")).and_then(Value::as_str)?;
    Some(clip(ws, MAX_TASK_COMMAND))
}

/// A workflow's name: the saved workflow it runs, or the name in its script's `meta`
/// (`\bname\s*:\s*["'`]([^"'`\n]+)["'`]`).
fn workflow_name(input: &Map<String, Value>) -> Option<String> {
    if let Some(n) = first_line(input.get("name"), MAX_TASK_TITLE) {
        return Some(n);
    }
    let script = input.get("script").and_then(Value::as_str).unwrap_or("");
    let quotes = ['"', '\'', '`'];
    let mut from = 0;
    while let Some(at) = script[from..].find("name") {
        let i = from + at;
        from = i + 1;
        if script[..i].ends_with(is_word) {
            continue;
        }
        let rest = js::trim_start(&script[i + 4..]);
        let Some(rest) = rest.strip_prefix(':') else { continue };
        let rest = js::trim_start(rest);
        let Some(rest) = rest.strip_prefix(quotes) else {
            continue;
        };
        let n = rest
            .find(|c: char| quotes.contains(&c) || c == '\n')
            .unwrap_or(rest.len());
        if n > 0 && rest[n..].starts_with(quotes) {
            return first_line(Some(&Value::String(rest[..n].to_string())), MAX_TASK_TITLE);
        }
    }
    None
}

/// Claude Code's own state of a session (its registry's status, else its list's), and when it was written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeState {
    pub status: Option<String>,
    pub at: Option<f64>,
}

/// Whether background work that a session's transcript started and has not seen end may still run, as far as Claude
/// Code's own state says: "idle" means that nothing runs in the background, "shell" that only shells and monitors do.
/// That state says nothing of work started after Claude Code wrote it. Work started before the session's Claude Code
/// (a conversation resumed or forked) ended with the Claude Code that ran it (mayRun of sessions.ts).
pub fn may_run(task: &BackgroundTask, claude: &ClaudeState, started_at: Option<Int>) -> bool {
    let task_at = task.started_at.map(|t| t.0 as f64);
    if let (Some(s), Some(t)) = (started_at, task_at)
        && t < s.0 as f64
    {
        return false;
    }
    if let (Some(at), Some(t)) = (claude.at, task_at)
        && t > at
    {
        return true;
    }
    match claude.status.as_deref() {
        Some("idle") => false,
        Some("shell") => matches!(task.kind, BackgroundTaskKind::Shell | BackgroundTaskKind::Monitor),
        _ => true,
    }
}

/// The background work that may still run (see may_run), in the order it started.
pub fn running_tasks(tasks: &[BackgroundTask], claude: &ClaudeState, started_at: Option<Int>) -> Vec<BackgroundTask> {
    tasks
        .iter()
        .filter(|t| may_run(t, claude, started_at))
        .cloned()
        .collect()
}

/// Transcripts record `cse_…`; the registry and the claude.ai URL use `session_…` with the same suffix.
pub fn to_url_session_id(id: &str) -> String {
    match id.strip_prefix("cse_") {
        Some(rest) => format!("session_{rest}"),
        None => id.to_string(),
    }
}

fn content_to_string(c: Option<&Value>) -> String {
    match c {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|b| match b {
                Value::Object(o) => match o.get("text") {
                    Some(Value::String(t)) => t.clone(),
                    _ if o.get("type").and_then(Value::as_str) == Some("image") => "[image]".into(),
                    _ => js::stringify(b),
                },
                b => js::stringify(b),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(v) => js::stringify(v),
    }
}

fn entry(
    uuid: &str,
    ts: Option<&str>,
    role: TranscriptEntryRole,
    blocks: Vec<TranscriptBlock>,
    side: bool,
) -> TranscriptEntry {
    TranscriptEntry {
        uuid: uuid.into(),
        ts: ts.map(str::to_string),
        role,
        blocks,
        is_sidechain: Some(side),
        compaction: None,
        interrupted: None,
    }
}

fn text_block(text: String) -> TranscriptBlock {
    TranscriptBlock::Text { text }
}

fn s<'a>(rec: &'a Value, key: &str) -> Option<&'a str> {
    rec.get(key).and_then(Value::as_str)
}

fn is_true(rec: &Value, key: &str) -> bool {
    rec.get(key) == Some(&Value::Bool(true))
}

/// Converts one transcript record into a renderable entry (or None) and updates `meta`.
pub fn parse_record(rec: &Value, meta: &mut TranscriptMeta) -> Option<TranscriptEntry> {
    let side = is_true(rec, "isSidechain");
    match s(rec, "type") {
        Some("ai-title") => {
            if let Some(t) = s(rec, "aiTitle") {
                meta.title = Some(t.into());
            }
            return None;
        }
        Some("custom-title") => {
            if let Some(t) = s(rec, "customTitle").map(js::trim).filter(|t| !t.is_empty()) {
                meta.custom_title = Some(t.into());
            }
            return None;
        }
        Some("pr-link") => {
            if let (Some(n @ Value::Number(_)), Some(url), Some(repo)) =
                (rec.get("prNumber"), s(rec, "prUrl"), s(rec, "prRepository"))
                && !meta.pr_links.iter().any(|p| p.url == url)
                && let Some(number) = Int::from_json(n)
            {
                meta.pr_links.push(PrLink {
                    number,
                    url: url.into(),
                    repository: repo.into(),
                });
            }
            return None;
        }
        Some("cost-state") => {
            if let Some(c) = rec.get("totalCostUSD").and_then(Value::as_f64) {
                meta.cost_usd = Some(c);
            }
            return None;
        }
        Some("bridge-session") => {
            if let Some(b) = s(rec, "bridgeSessionId") {
                meta.bridge_session_id = Some(to_url_session_id(b));
            }
            return None;
        }
        Some("attachment") => {
            let a = rec.get("attachment");
            let at = |k: &str| a.and_then(|a| a.get(k));
            let kind = at("type").and_then(Value::as_str);
            // A message the person sent while Claude worked, which Claude got before the turn ended: Claude Code
            // records no user message for it, only this.
            if kind == Some("queued_command")
                && at("commandMode").and_then(Value::as_str) == Some("prompt")
                && at("origin").and_then(|o| o.get("kind")).and_then(Value::as_str) == Some("human")
                && let Some(prompt) = at("prompt").and_then(Value::as_str)
                && !side
            {
                let mut user = rec.clone();
                if let Value::Object(o) = &mut user {
                    o.insert("type".into(), "user".into());
                    o.insert("message".into(), serde_json::json!({"role": "user", "content": prompt}));
                }
                return parse_record(&user, meta);
            }
            // Claude Code tells the model which model it is at the start of a turn.
            if kind == Some("model") && !side {
                let identity = at("identity");
                let name = identity
                    .and_then(|i| i.get("marketingName"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        identity
                            .and_then(|i| i.get("modelId"))
                            .and_then(Value::as_str)
                            .map(model_label)
                    });
                if let Some(n) = name.filter(|n| !n.is_empty()) {
                    meta.model = Some(n.clone());
                    meta.named_model = Some(n);
                }
            }
            // A notice queued for Claude, such as one that background work has ended.
            if let Some(prompt) = at("prompt").and_then(Value::as_str)
                && !side
            {
                meta.background.notices(prompt);
            }
            return None;
        }
        Some("queue-operation") => {
            // What Claude Code queued for Claude: Claude Code's notices about background work are recorded here first.
            if let Some(c) = s(rec, "content") {
                meta.background.notices(c);
            }
            return None;
        }
        Some("user" | "assistant" | "system") => {}
        _ => return None,
    }
    let kind = s(rec, "type").unwrap_or_default();
    // Claude Code's notices come as messages to Claude (not in a tool's result, which could quote one). The
    // subagents' own work is not followed.
    if kind == "user" && !side {
        meta.background.notices(&message_text(rec));
    }
    if is_true(rec, "isMeta") {
        return None;
    }
    if let Some(branch) = s(rec, "gitBranch").filter(|b| !b.is_empty()) {
        meta.git_branch = Some(branch.into());
    }
    let ts = s(rec, "timestamp");
    let at = ts.and_then(js::date_parse);
    if let Some(t) = at
        && t > meta.last_activity_at.unwrap_or(0)
    {
        meta.last_activity_at = Some(t);
    }
    let uuid = s(rec, "uuid").unwrap_or("");

    if kind == "system" {
        if s(rec, "subtype") == Some("compact_boundary") {
            let text = s(rec, "content")
                .filter(|c| !c.is_empty())
                .unwrap_or("Conversation compacted");
            return Some(TranscriptEntry {
                compaction: Some(TranscriptEntryCompaction::Mark),
                ..entry(
                    uuid,
                    ts,
                    TranscriptEntryRole::System,
                    vec![text_block(text.into())],
                    side,
                )
            });
        }
        let run = rec
            .get("commandRun")
            .and_then(|r| r.get("command"))
            .and_then(Value::as_str);
        if run.is_some_and(|c| RENAME_COMMANDS.contains(&c)) {
            return None;
        }
        let text = s(rec, "content").map(|raw| command_note(raw, meta).unwrap_or_else(|| raw.to_string()));
        return text.filter(|t| !t.is_empty()).map(|t| {
            entry(
                uuid,
                ts,
                TranscriptEntryRole::System,
                vec![text_block(clip(&t, MAX_TEXT))],
                side,
            )
        });
    }

    let message = rec.get("message");
    let content = message.and_then(|m| m.get("content"));
    if kind == "assistant"
        && !side
        && let Some(model) = message.and_then(|m| m.get("model")).and_then(Value::as_str)
        && !model.starts_with('<')
    {
        let label = model_label(model);
        if meta.named_model.as_deref().is_some_and(|n| base_model(n) != label) {
            meta.named_model = None;
        }
        meta.model = Some(label);
        // Each reply records the effort level it was made with.
        if let Some(e) = s(rec, "effort").filter(|e| EFFORTS.contains(e)) {
            meta.effort = effort_of(e);
        }
    }
    if is_true(rec, "isCompactSummary") {
        // The summary a compaction left, recorded as a user message: a system entry that goes with the compaction's
        // mark.
        let summary = compact_summary_text(&content_to_string(content));
        if summary.is_empty() {
            return None;
        }
        return Some(TranscriptEntry {
            compaction: Some(TranscriptEntryCompaction::Summary),
            ..entry(
                uuid,
                ts,
                TranscriptEntryRole::System,
                vec![text_block(clip(&summary, MAX_SUMMARY))],
                side,
            )
        });
    }
    if kind == "user" {
        // Claude Code's notices about background work are shown as notes, not as something the user said.
        let text = match content {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Array(a)) if a.iter().all(|b| b.get("type").and_then(Value::as_str) == Some("text")) => {
                Some(content_to_string(content))
            }
            _ => None,
        };
        if let Some(text) = text {
            let (notes, rest) = split_notices(&text);
            if !notes.is_empty() && unwrap_pasted(&rest).is_empty() {
                return Some(entry(
                    uuid,
                    ts,
                    TranscriptEntryRole::System,
                    vec![text_block(clip(&notes.join("\n"), MAX_TEXT))],
                    side,
                ));
            }
        }
        if let Some(Value::String(c)) = content
            && let Some(note) = command_note(c, meta)
        {
            // Slash commands (such as /model) and their output are shown as notes, not as something the user said.
            return (!note.is_empty()).then(|| {
                entry(
                    uuid,
                    ts,
                    TranscriptEntryRole::System,
                    vec![text_block(clip(&note, MAX_TEXT))],
                    side,
                )
            });
        }
    }
    let role = if kind == "user" {
        TranscriptEntryRole::User
    } else {
        TranscriptEntryRole::Assistant
    };
    let mut blocks = Vec::new();
    let mut interrupted = false;
    let mut push_text = |raw: &str, blocks: &mut Vec<TranscriptBlock>| {
        let t = if kind == "user" {
            unwrap_pasted(&split_notices(raw).1)
        } else {
            raw.to_string()
        };
        if t.is_empty() {
            return;
        }
        if t.starts_with("[Request interrupted by user") {
            interrupted = true;
        }
        blocks.push(text_block(clip(&t, MAX_TEXT)));
    };
    // What Claude Code kept about a tool's result goes with the record: it says which one only when it holds one.
    let results = match content {
        Some(Value::Array(a)) => a
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            .count(),
        _ => 0,
    };
    match content {
        Some(Value::String(c)) => push_text(c, &mut blocks),
        Some(Value::Array(a)) => {
            for b in a {
                if !b.is_object() {
                    continue;
                }
                match s(b, "type") {
                    Some("text") => push_text(s(b, "text").unwrap_or(""), &mut blocks),
                    Some("tool_use") => {
                        let id = s(b, "id");
                        let name = s(b, "name");
                        let input = b.get("input");
                        let assistant = kind == "assistant";
                        if assistant
                            && !side
                            && name == Some("AskUserQuestion")
                            && let (Some(id), Some(Value::Object(i))) = (id.filter(|i| !i.is_empty()), input)
                        {
                            meta.question = Some(Question {
                                tool_use_id: id.into(),
                                input: i.clone(),
                                at,
                            });
                        }
                        if assistant && !side {
                            meta.background.call(id, name.unwrap_or(""), input, at);
                        }
                        if assistant
                            && let Some(t) = at
                            && matches!(name, Some("CronCreate" | "ScheduleWakeup"))
                        {
                            meta.scheduled_at = Some(t);
                        }
                        if assistant
                            && !side
                            && let Some(id) = id.filter(|i| !i.is_empty())
                        {
                            let input = match input {
                                Some(Value::Object(o)) => o.clone(),
                                _ => Map::new(),
                            };
                            let calls = meta.open_calls.get_or_insert_with(Vec::new);
                            calls.push(OpenCall {
                                tool_use_id: id.into(),
                                name: name.unwrap_or("").into(),
                                input,
                                at,
                                cwd: s(rec, "cwd").filter(|c| !c.is_empty()).map(str::to_string),
                            });
                            if calls.len() > MAX_OPEN_CALLS {
                                calls.remove(0);
                            }
                        }
                        let shown = match input {
                            None | Some(Value::Null) => "{}".to_string(),
                            Some(i) => js::stringify(i),
                        };
                        let sent = if assistant && name == Some(SEND_FILE_TOOL) {
                            sent_of(input, s(rec, "cwd"), meta)
                        } else {
                            None
                        };
                        blocks.push(TranscriptBlock::ToolUse {
                            id: id.map(str::to_string),
                            name: name.unwrap_or("tool").into(),
                            input: clip(&shown, MAX_TOOL),
                            summary: Some(input_summary(input, 300)),
                            sent,
                        });
                    }
                    Some("tool_result") => {
                        let done = s(b, "tool_use_id");
                        if meta
                            .question
                            .as_ref()
                            .is_some_and(|q| Some(q.tool_use_id.as_str()) == done)
                        {
                            meta.question = None;
                        }
                        if let Some(calls) = &mut meta.open_calls {
                            calls.retain(|c| Some(c.tool_use_id.as_str()) != done);
                            if calls.is_empty() {
                                meta.open_calls = None;
                            }
                        }
                        let text = content_to_string(b.get("content"));
                        let is_error = is_true(b, "is_error");
                        if kind == "user" && !side {
                            let kept = if results == 1 { rec.get("toolUseResult") } else { None };
                            meta.background.result(done, kept, &text, is_error, at);
                        }
                        blocks.push(TranscriptBlock::ToolResult {
                            tool_use_id: done.map(str::to_string),
                            content: clip(&text, MAX_TOOL),
                            is_error,
                        });
                    }
                    Some("image") => blocks.push(TranscriptBlock::Image),
                    // thinking and other block types are not shown.
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if blocks.is_empty() {
        return None;
    }
    // The person wrote something (or stopped Claude) since the question: it is no longer waiting for an answer.
    if kind == "user" && !side && blocks.iter().any(|b| matches!(b, TranscriptBlock::Text { .. })) {
        meta.question = None;
        meta.open_calls = None;
    }
    let mut e = entry(uuid, ts, role, blocks, side);
    if interrupted {
        e.interrupted = Some(true);
    }
    Some(e)
}

/// Each complete line's entry, with where its line starts in `buf`.
fn parse_lines(buf: &[u8], meta: &mut TranscriptMeta, mut each: impl FnMut(TranscriptEntry, usize)) {
    let mut start = 0;
    while let Some(nl) = buf[start..].iter().position(|b| *b == b'\n') {
        let at = start;
        let line = String::from_utf8_lossy(&buf[start..start + nl]);
        start += nl + 1;
        if js::trim(&line).is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if rec.is_object()
            && let Some(entry) = parse_record(&rec, meta)
        {
            each(entry, at);
        }
    }
}

/// How much of a transcript is read and parsed at a time. A long conversation runs to hundreds of MB, and parsing it
/// whole stops the daemon for seconds: between pieces, it answers the hooks and the terminals.
const READ_BYTES: usize = 1024 * 1024;

/// Follows a transcript from its start: reads what was appended since the last read, and keeps where each entry's
/// line starts, so that a page of entries is read from those lines only.
#[derive(Debug)]
pub struct TranscriptTail {
    pub file: PathBuf,
    /// Bytes read; the last `rest.len()` of them are a line not complete yet.
    offset: u64,
    rest: Vec<u8>,
    /// Where the line of each entry read starts, by the entry's index.
    starts: Vec<u64>,
}

/// A page of a conversation: up to `limit` entries before an entry, where they start, and how many there are.
#[derive(Debug, PartialEq)]
pub struct Page {
    pub entries: Vec<TranscriptEntry>,
    pub start: i64,
    pub total: i64,
}

impl TranscriptTail {
    pub fn new(file: PathBuf) -> Self {
        TranscriptTail {
            file,
            offset: 0,
            rest: Vec::new(),
            starts: Vec::new(),
        }
    }

    /// The entries appended since the last read, a piece of the file at a time (each given to `each`); `meta` takes
    /// what they say.
    pub async fn read(&mut self, meta: &mut TranscriptMeta, mut each: impl FnMut(Vec<TranscriptEntry>)) {
        let Ok(mut fh) = tokio::fs::File::open(&self.file).await else {
            return;
        };
        let Ok(size) = fh.metadata().await.map(|m| m.len()) else {
            return;
        };
        if size < self.offset {
            // The file was rewritten; start over.
            self.offset = 0;
            self.rest.clear();
            self.starts.clear();
        }
        while self.offset < size {
            let mut chunk = vec![0u8; READ_BYTES.min((size - self.offset) as usize)];
            if fh.seek(std::io::SeekFrom::Start(self.offset)).await.is_err() {
                return;
            }
            let n = match fh.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut data = std::mem::take(&mut self.rest);
            let base = self.offset - data.len() as u64;
            data.extend_from_slice(&chunk[..n]);
            self.offset += n as u64;
            let complete = data.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            self.rest = data[complete..].to_vec();
            let mut out = Vec::new();
            let starts = &mut self.starts;
            parse_lines(&data[..complete], meta, |entry, at| {
                out.push(entry);
                starts.push(base + at as u64);
            });
            if !out.is_empty() {
                each(out);
            }
            // Between pieces, the rest of the daemon goes on.
            tokio::task::yield_now().await;
        }
    }

    /// Up to `limit` entries just before the entry `before` (the latest without it), of those read so far.
    pub async fn page(&self, before: Option<i64>, limit: i64) -> std::io::Result<Page> {
        let total = self.starts.len() as i64;
        let end = before.unwrap_or(total).clamp(0, total);
        let start = (end - limit).max(0);
        if start >= end {
            return Ok(Page {
                entries: Vec::new(),
                start,
                total,
            });
        }
        let from = self.starts[start as usize];
        let to = if end < total {
            self.starts[end as usize]
        } else {
            self.offset - self.rest.len() as u64
        };
        let mut entries = Vec::new();
        // An entry is made from its own line alone; what the lines say about the session was taken when they were read.
        let buf = read_range(&self.file, from, to - from).await?;
        parse_lines(&buf, &mut TranscriptMeta::default(), |e, _| entries.push(e));
        Ok(Page { entries, start, total })
    }
}

async fn read_range(file: &Path, start: u64, length: u64) -> std::io::Result<Vec<u8>> {
    let mut fh = tokio::fs::File::open(file).await?;
    fh.seek(std::io::SeekFrom::Start(start)).await?;
    let mut buf = Vec::new();
    fh.take(length).read_to_end(&mut buf).await?;
    Ok(buf)
}

/// Reads a transcript to its end for what it says about the session; browsers load its entries a page at a time.
pub async fn follow_transcript(file: PathBuf) -> (TranscriptTail, TranscriptMeta) {
    let mut tail = TranscriptTail::new(file);
    let mut meta = TranscriptMeta::default();
    tail.read(&mut meta, |_| {}).await;
    (tail, meta)
}

/// How many bytes of entries one transcript.append holds at most: the hub closes the connection on a message over
/// 16 MB.
const MAX_APPEND_BYTES: usize = 4 * 1024 * 1024;

/// Entries in runs that each fit in one transcript.append, in order; an entry larger than that goes alone.
pub fn append_batches(entries: Vec<TranscriptEntry>, max: Option<usize>) -> Vec<Vec<TranscriptEntry>> {
    let max = max.unwrap_or(MAX_APPEND_BYTES);
    let mut out = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    for entry in entries {
        let size = serde_json::to_vec(&entry).map_or(0, |v| v.len());
        if !batch.is_empty() && bytes + size > max {
            out.push(std::mem::take(&mut batch));
            bytes = 0;
        }
        batch.push(entry);
        bytes += size;
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    out
}

/// Where Claude Code keeps a session's transcript, in any folder of ~/.claude/projects (findTranscript).
pub async fn find_transcript(claude_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = claude_dir.join("projects");
    let mut rd = tokio::fs::read_dir(&projects).await.ok()?;
    let mut dirs = Vec::new();
    while let Ok(Some(d)) = rd.next_entry().await {
        if d.file_type().await.is_ok_and(|t| t.is_dir()) {
            dirs.push(d.path());
        }
    }
    for d in dirs {
        let file = d.join(format!("{session_id}.jsonl"));
        if tokio::fs::metadata(&file).await.is_ok() {
            return Some(file);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(records: &[Value]) -> (Vec<TranscriptEntry>, TranscriptMeta) {
        let mut meta = TranscriptMeta::default();
        let entries = records.iter().filter_map(|r| parse_record(r, &mut meta)).collect();
        (entries, meta)
    }

    fn texts(e: &TranscriptEntry) -> Vec<&str> {
        e.blocks
            .iter()
            .filter_map(|b| match b {
                TranscriptBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn call(id: &str, name: &str, input: Value, ts: &str) -> Value {
        json!({"type": "assistant", "uuid": format!("a-{id}"), "timestamp": ts, "message": {"model": "claude-haiku-5-5", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
    }

    fn result(id: &str, text: &str, kept: Option<Value>, ts: &str) -> Value {
        let mut r = json!({"type": "user", "uuid": format!("u-{id}"), "timestamp": ts, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": text}]}});
        if let Some(k) = kept {
            r["toolUseResult"] = k;
        }
        r
    }

    fn ms(s: &str) -> i64 {
        js::date_parse(s).unwrap()
    }

    #[test]
    fn names_of_models() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("claude-haiku-5"), "Haiku 5");
        assert_eq!(model_label("claude-3-5-sonnet"), "claude-3-5-sonnet");
        assert_eq!(base_model("Opus 4.6 (1M context)"), "Opus 4.6");
        assert_eq!(base_model("Opus 4.6"), "Opus 4.6");
        assert_eq!(base_model("a (b) c"), "a (b) c");
    }

    #[test]
    fn user_text_assistant_tools_and_meta() {
        let (entries, meta) = parse(&[
            json!({"type": "user", "uuid": "u1", "timestamp": "2026-11-11T08:56:45.000Z", "gitBranch": "main", "message": {"role": "user", "content": "[Request interrupted by user]"}}),
            json!({"type": "assistant", "uuid": "a1", "effort": "high", "message": {"model": "claude-opus-5-5", "content": [
                {"type": "thinking", "thinking": "..."},
                {"type": "text", "text": "実行します"},
                {"type": "tool_use", "id": "t1", "name": "Write", "input": {"file_path": "/x.ts", "n": 1.0, "content": "a".repeat(5000)}}
            ]}}),
            json!({"type": "ai-title", "aiTitle": "Title"}),
            json!({"type": "pr-link", "prNumber": 12, "prUrl": "https://github.com/o/r/pull/12", "prRepository": "o/r"}),
            json!({"type": "pr-link", "prNumber": 12, "prUrl": "https://github.com/o/r/pull/12", "prRepository": "o/r"}),
            json!({"type": "cost-state", "totalCostUSD": 0.25}),
            json!({"type": "bridge-session", "bridgeSessionId": "cse_abc"}),
            json!({"type": "user", "isMeta": true, "message": {"content": "hidden"}}),
        ]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].interrupted, Some(true));
        assert_eq!(entries[0].role, TranscriptEntryRole::User);
        let TranscriptBlock::ToolUse { input, summary, .. } = &entries[1].blocks[1] else {
            panic!()
        };
        assert_eq!(summary.as_deref(), Some("/x.ts"));
        assert!(input.starts_with(r#"{"file_path":"/x.ts","n":1,"content":"aaa"#));
        assert!(input.ends_with("… (+3040 chars)"));
        assert_eq!(meta.git_branch.as_deref(), Some("main"));
        assert_eq!(meta.last_activity_at, Some(ms("2026-11-11T08:56:45.000Z")));
        assert_eq!(
            (meta.model.as_deref(), meta.effort),
            (Some("Opus 5.5"), Some(EffortLevel::High))
        );
        assert_eq!(meta.title.as_deref(), Some("Title"));
        assert_eq!(meta.pr_links.len(), 1);
        assert_eq!(meta.cost_usd, Some(0.25));
        assert_eq!(meta.bridge_session_id.as_deref(), Some("session_abc"));
    }

    #[test]
    fn commands_and_what_they_printed() {
        let (entries, meta) = parse(&[
            json!({"type": "user", "message": {"content": "<command-message>model</command-message>\n<command-name>/model</command-name>\n<command-args>opus</command-args>"}}),
            json!({"type": "user", "message": {"content": "<local-command-stdout>Set model to Opus 4.6 (1M context) for this session only</local-command-stdout>"}}),
            json!({"type": "user", "message": {"content": "<local-command-stdout>Set effort level to xhigh</local-command-stdout>"}}),
            json!({"type": "system", "content": "<local-command-stdout>Ultracode on</local-command-stdout>"}),
            json!({"type": "user", "message": {"content": "<command-name>/rename</command-name>"}}),
            json!({"type": "user", "message": {"content": "<local-command-stdout>Session renamed to: x</local-command-stdout>"}}),
            json!({"type": "system", "commandRun": {"command": "rename"}, "content": "anything"}),
        ]);
        let shown: Vec<Vec<&str>> = entries.iter().map(texts).collect();
        assert_eq!(
            shown,
            [
                vec!["/model opus"],
                vec!["Set model to Opus 4.6 (1M context) for this session only"],
                vec!["Set effort level to xhigh"],
                vec!["Ultracode on"],
            ]
        );
        assert!(entries.iter().all(|e| e.role == TranscriptEntryRole::System));
        assert_eq!(meta.named_model.as_deref(), Some("Opus 4.6 (1M context)"));
        assert_eq!(meta.session_switches, Some(1));
        assert_eq!(meta.effort, Some(EffortLevel::Xhigh));
        assert_eq!(meta.ultracode, Some(true));
    }

    #[test]
    fn pasted_text_notices_and_compaction() {
        assert_eq!(
            unwrap_pasted("<pasted_content id=\"x\">\nhello\n</pasted_content id=\"x\">"),
            "hello"
        );
        assert_eq!(unwrap_pasted("a <pasted_content>b</pasted_content> c"), "a b c");
        assert_eq!(
            unwrap_pasted("<pasted_contentX>b</pasted_content>"),
            "<pasted_contentX>b</pasted_content>"
        );
        let notice = "<task-notification><task-id>b1</task-id><status>completed</status><summary>Done</summary></task-notification>";
        let (notes, rest) = split_notices(&format!("{notice} and more"));
        assert_eq!((notes, rest.as_str()), (vec!["Done".to_string()], "and more"));
        let summary = "This session is being continued.\nSummary:\n<summary>The work</summary>\n\nIf you need specific details from before compaction, read it.";
        assert_eq!(compact_summary_text(summary), "The work");
        let (entries, _) = parse(&[
            json!({"type": "system", "subtype": "compact_boundary"}),
            json!({"type": "user", "isCompactSummary": true, "message": {"content": summary}}),
            json!({"type": "user", "message": {"content": notice}}),
        ]);
        assert_eq!(entries[0].compaction, Some(TranscriptEntryCompaction::Mark));
        assert_eq!(texts(&entries[0]), ["Conversation compacted"]);
        assert_eq!(entries[1].compaction, Some(TranscriptEntryCompaction::Summary));
        assert_eq!(texts(&entries[2]), ["Done"]);
        assert_eq!(entries[2].role, TranscriptEntryRole::System);
    }

    #[test]
    fn background_work_and_what_claude_code_says_of_it() {
        let (_, mut meta) = parse(&[
            call(
                "a1",
                "Agent",
                json!({"description": "reader 2", "prompt": "…"}),
                "2026-11-14T16:23:04.000Z",
            ),
            result(
                "a1",
                "Async agent launched successfully.",
                Some(json!({"status": "async_launched", "agentId": "aeec7"})),
                "2026-11-14T16:23:04.500Z",
            ),
            call(
                "t1",
                "Bash",
                json!({"command": "sleep 900\nmore", "run_in_background": true}),
                "2026-11-14T16:30:00.000Z",
            ),
            result(
                "t1",
                "Command running in background with ID: b1.",
                None,
                "2026-11-14T16:30:00.500Z",
            ),
            call(
                "m1",
                "Monitor",
                json!({"ws": {"url": "wss://x"}}),
                "2026-11-14T16:30:01.000Z",
            ),
            result("m1", "Monitor started (task m-1)", None, "2026-11-14T16:30:01.500Z"),
            call(
                "w1",
                "Workflow",
                json!({"script": "export const meta = { name: 'review-all' }"}),
                "2026-11-14T16:30:02.000Z",
            ),
            result(
                "w1",
                "Workflow launched in background. Task ID: w-1",
                None,
                "2026-11-14T16:30:02.500Z",
            ),
            call("s1", "TaskStop", json!({"task_id": "m-1"}), "2026-11-14T16:30:03.000Z"),
            result("s1", "stopped", None, "2026-11-14T16:30:03.500Z"),
        ]);
        let list = meta.background.list();
        let got: Vec<(&str, BackgroundTaskKind, &str, Option<&str>)> = list
            .iter()
            .map(|t| (t.id.as_str(), t.kind, t.title.as_str(), t.command.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("aeec7", BackgroundTaskKind::Agent, "reader 2", None),
                ("b1", BackgroundTaskKind::Shell, "sleep 900", Some("sleep 900\nmore")),
                ("w-1", BackgroundTaskKind::Workflow, "review-all", None),
            ]
        );
        let claude = ClaudeState {
            status: Some("shell".into()),
            at: Some(ms("2026-11-14T16:31:00.000Z") as f64),
        };
        meta.background.settle(|x| may_run(x, &claude, None));
        let ids: Vec<String> = meta.background.list().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["b1"]);
        // The end that a notice tells.
        let mut meta2 = TranscriptMeta::default();
        meta2
            .background
            .notices("<task-notification><task-id> b1 </task-id><status> killed </status></task-notification>");
        assert!(meta2.background.ended.contains("b1"));
    }

    #[test]
    fn claude_codes_state_says_what_still_runs() {
        let task = |id: &str, kind, at: i64| BackgroundTask {
            id: id.into(),
            kind,
            title: id.into(),
            command: None,
            started_at: Some(Int(at)),
        };
        use BackgroundTaskKind::*;
        let all = [
            task("s", Shell, 2000),
            task("m", Monitor, 2000),
            task("a", Agent, 2000),
            task("w", Workflow, 2000),
            task("old", Shell, 500),
        ];
        let ids = |claude: ClaudeState, started: Option<i64>| -> Vec<String> {
            running_tasks(&all, &claude, started.map(Int))
                .into_iter()
                .map(|t| t.id)
                .collect()
        };
        let st = |s: &str, at: Option<f64>| ClaudeState {
            status: Some(s.into()),
            at,
        };
        assert!(ids(st("idle", None), Some(1000)).is_empty());
        assert_eq!(ids(st("shell", None), Some(1000)), ["s", "m"]);
        assert_eq!(ids(st("busy", None), Some(1000)), ["s", "m", "a", "w"]);
        assert_eq!(ids(st("waiting", None), None), ["s", "m", "a", "w", "old"]);
        assert_eq!(ids(st("idle", Some(1500.0)), Some(1000)), ["s", "m", "a", "w"]);
        assert!(ids(st("idle", Some(2500.0)), Some(1000)).is_empty());
    }

    #[test]
    fn files_claude_sent_and_questions() {
        let (entries, meta) = parse(&[json!({"type": "assistant", "cwd": "/work", "message": {"content": [
            {"type": "tool_use", "id": "f1", "name": "SendUserFile", "input": {"files": ["shot.png", "/tmp/a.pdf"], "caption": " look ", "display": "attach"}},
            {"type": "tool_use", "id": "q1", "name": "AskUserQuestion", "input": {"questions": []}}
        ]}})]);
        let TranscriptBlock::ToolUse { sent: Some(sent), .. } = &entries[0].blocks[0] else {
            panic!()
        };
        assert_eq!((sent.caption.as_deref(), sent.attach), (Some("look"), Some(true)));
        assert_eq!(
            meta.sent_files.unwrap().into_iter().collect::<Vec<_>>(),
            ["/work/shot.png"]
        );
        assert_eq!(meta.question.map(|q| q.tool_use_id), Some("q1".into()));
        assert_eq!(meta.open_calls.map(|c| c.len()), Some(2));
    }

    #[tokio::test]
    async fn tail_reads_what_is_appended_and_pages() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.jsonl");
        let line = |i: usize| {
            format!(
                "{}\n",
                json!({"type": "user", "uuid": format!("u{i}"), "message": {"content": format!("m{i}")}})
            )
        };
        std::fs::write(&file, (0..5).map(line).collect::<String>()).unwrap();
        let (mut tail, mut meta) = follow_transcript(file.clone()).await;
        let page = tail.page(None, 2).await.unwrap();
        assert_eq!((page.start, page.total), (3, 5));
        assert_eq!(
            page.entries.iter().map(|e| e.uuid.as_str()).collect::<Vec<_>>(),
            ["u3", "u4"]
        );
        let page = tail.page(Some(3), 10).await.unwrap();
        assert_eq!((page.start, page.entries.len()), (0, 3));
        assert!(tail.page(Some(0), 10).await.unwrap().entries.is_empty());
        // A line written in two pieces is read once whole.
        let more = line(5);
        let (a, b) = more.split_at(10);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(a.as_bytes())
            .unwrap();
        let mut got = Vec::new();
        tail.read(&mut meta, |e| got.extend(e)).await;
        assert!(got.is_empty());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b.as_bytes())
            .unwrap();
        tail.read(&mut meta, |e| got.extend(e)).await;
        assert_eq!(got.iter().map(|e| e.uuid.as_str()).collect::<Vec<_>>(), ["u5"]);
        assert_eq!(tail.page(None, 1).await.unwrap().total, 6);
        // Batches that fit in a message.
        let batches = append_batches(got.clone().into_iter().chain(got.clone()).collect(), Some(10));
        assert_eq!(batches.len(), 2);
    }

    use std::io::Write;
}
