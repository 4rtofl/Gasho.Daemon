// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What Codex's app-server says, in Gasho's terms (codex-map.ts): a thread's status, the items of its conversation, and
// the approvals it asks for. The app-server's messages are read as JSON, field by field, as the TypeScript version
// reads only the fields it uses.
use std::collections::HashSet;

use gasho_protocol::{
    AgentModel, AskedOption, AskedQuestion, Int, PermissionDecision, PermissionRequestInfo, QuestionAnswer,
    SessionStatus, SkillInfo, TranscriptBlock, TranscriptEntry, TranscriptEntryCompaction, TranscriptEntryRole,
};
use serde_json::{Map, Value, json};

use crate::js::{self, string_of, stringify};
use crate::orchestration::{MAX_ANSWER_SHOWN, is_on_subtasks};
use crate::skills::one_line;
use crate::util::{clip, input_summary, iso_time, js_len};

/// As for Claude Code's transcripts (transcript.rs) and hooks (hooks.rs).
const MAX_TEXT: usize = 40000;
const MAX_TOOL: usize = 2000;
const MAX_SUMMARY: usize = 300;
const MAX_HOOK_SUMMARY: usize = 200;
/// The command that compacts a thread (thread/compact/start), offered with Codex's skills after "/".
const COMPACT: &str = "compact";
const COMPACT_DESCRIPTION: &str = "これまでの会話を要約して、コンテキストを空けます";

/// idle, busy, or waiting for an answer. After a system error the thread takes the next input, as an idle one does.
pub fn session_status_of(status: Option<&Value>) -> SessionStatus {
    match status.and_then(|s| s.get("type")).and_then(Value::as_str) {
        Some("idle" | "systemError") => SessionStatus::Idle,
        Some("active") => {
            let waits = status
                .and_then(|s| s.get("activeFlags"))
                .and_then(Value::as_array)
                .is_some_and(|f| {
                    f.iter()
                        .any(|f| matches!(f.as_str(), Some("waitingOnApproval" | "waitingOnUserInput")))
                });
            if waits {
                SessionStatus::Waiting
            } else {
                SessionStatus::Busy
            }
        }
        _ => SessionStatus::Unknown,
    }
}

/// What turn/start takes as an input: its text (none when it is empty), then the images Codex is to see.
pub fn user_input(text: &str, images: &[String]) -> Value {
    let text = (!text.is_empty()).then(|| json!({ "type": "text", "text": text, "text_elements": [] }));
    let images = images.iter().map(|path| json!({ "type": "localImage", "path": path }));
    Value::Array(text.into_iter().chain(images).collect())
}

/// What an input to a session of Codex asks for. As in Claude Code, a text that starts with "!" is a command for the
/// shell (thread/shellCommand), and "/compact" compacts the thread; the rest is a message, which starts a turn.
#[derive(Debug, PartialEq)]
pub enum InputKind<'a> {
    Shell(&'a str),
    Compact,
    Message,
}

pub fn input_kind(text: &str) -> InputKind<'_> {
    if let Some(command) = text.strip_prefix('!') {
        return InputKind::Shell(js::trim(command));
    }
    if js::trim(text) == format!("/{COMPACT}") {
        return InputKind::Compact;
    }
    InputKind::Message
}

/// The name a message gives after "/" ("/review-agent the last commit" → "review-agent").
pub fn slash_name(text: &str) -> Option<&str> {
    text.strip_prefix('/')?
        .split(js::is_space)
        .next()
        .filter(|n| !n.is_empty())
}

/// The skills of skills/list that are on, in its order.
fn listed_skills(listed: &Value) -> impl Iterator<Item = &Value> {
    listed
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| d.get("skills").and_then(Value::as_array))
        .flatten()
        .filter(|s| s.get("enabled").and_then(Value::as_bool) != Some(false))
}

/// The file of the skill of this name that skills/list gives, for turn/start to use it.
pub fn skill_path<'a>(listed: &'a Value, name: &str) -> Option<&'a str> {
    listed_skills(listed)
        .find(|s| s.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|s| s.get("path").and_then(Value::as_str))
}

/// What "/" offers in a session of Codex: compacting the thread, then the skills of skills/list by name. A skill
/// named "compact" is left out, as "/compact" compacts.
pub fn skills_of(listed: &Value) -> Vec<SkillInfo> {
    let mut taken = HashSet::from([COMPACT.to_string()]);
    let mut skills: Vec<SkillInfo> = listed_skills(listed)
        .filter_map(|s| {
            let name = s.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())?;
            if !taken.insert(name.to_string()) {
                return None;
            }
            fn short(v: Option<&Value>) -> Option<&str> {
                v.and_then(Value::as_str).filter(|d| !js::trim(d).is_empty())
            }
            let description = short(s.get("interface").and_then(|i| i.get("shortDescription")))
                .or_else(|| short(s.get("shortDescription")))
                .or_else(|| short(s.get("description")));
            Some(SkillInfo {
                name: name.into(),
                description: one_line(description),
            })
        })
        .collect();
    // JavaScript compares the names by their UTF-16 code units (as skills.rs).
    skills.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    let mut out = vec![SkillInfo {
        name: COMPACT.into(),
        description: Some(COMPACT_DESCRIPTION.into()),
    }];
    out.extend(skills);
    out
}

/// What turn/start takes for a message that names a skill after "/": its text as typed, its images, and the skill.
pub fn skill_input(text: &str, images: &[String], name: &str, path: &str) -> Value {
    let mut input = user_input(text, images);
    if let Some(items) = input.as_array_mut() {
        items.push(json!({ "type": "skill", "name": name, "path": path }));
    }
    input
}

/// One of the models Codex offers (model/list).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexModel {
    /// What turn/start and config's `model` take for it.
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    /// The one Codex uses when the person's config names none.
    pub is_default: bool,
    /// It has the service tier FAST_TIER, which Codex names Fast.
    pub fast: bool,
}

/// What thread/settings/update takes, and Codex tells, as the `serviceTier` of a thread with Fast on.
pub const FAST_TIER: &str = "priority";

impl CodexModel {
    /// The model as Gasho lists it to switch to.
    pub fn agent_model(&self) -> AgentModel {
        AgentModel {
            id: self.id.clone(),
            name: self.name.clone(),
            efforts: self.efforts.clone(),
            default_effort: self.default_effort.clone(),
            fast: self.fast.then_some(true),
        }
    }
}

/// The models of a page of model/list: each with what turn/start takes for it, its name, and its effort levels. One
/// that is hidden is left out, as Codex's own picker leaves it out. What Gasho lists and what it takes come both from
/// here, so that they agree.
pub fn models_of(page: &Value) -> Vec<CodexModel> {
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    page.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("hidden").and_then(Value::as_bool) != Some(true))
        .filter_map(|m| {
            let id = text(m, "model").or_else(|| text(m, "id"))?;
            Some(CodexModel {
                name: text(m, "displayName").unwrap_or_else(|| id.clone()),
                efforts: m
                    .get("supportedReasoningEfforts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|e| text(e, "reasoningEffort"))
                    .collect(),
                default_effort: text(m, "defaultReasoningEffort"),
                is_default: m.get("isDefault").and_then(Value::as_bool) == Some(true),
                fast: m.get("serviceTiers").and_then(Value::as_array).is_some_and(|tiers| {
                    tiers
                        .iter()
                        .any(|t| t.get("id").and_then(Value::as_str) == Some(FAST_TIER))
                }),
                id,
            })
        })
        .collect()
}

/// `new Date(ms).toISOString()` of a number; none for anything else (and for a time Date cannot hold).
fn ts_of(ms: Option<&Value>) -> Option<String> {
    let ms = ms?.as_f64()?;
    (ms.is_finite() && ms.abs() <= 8.64e15).then(|| iso_time(ms.trunc() as i64))
}

/// `${v}` of a field that may be missing.
pub fn text_of(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".to_string(), string_of)
}

fn item_id(item: &Value) -> String {
    text_of(item.get("id"))
}

fn entry(uuid: String, ts: Option<String>, role: TranscriptEntryRole, blocks: Vec<TranscriptBlock>) -> TranscriptEntry {
    TranscriptEntry {
        blocks,
        compaction: None,
        interrupted: None,
        is_sidechain: None,
        queued: None,
        role,
        stop_blocked: None,
        ts,
        uuid,
    }
}

fn text_block(text: String) -> TranscriptBlock {
    TranscriptBlock::Text { cards: None, text }
}

fn tool_use(item: &Value, name: String, input: &Value, summary: Option<String>) -> TranscriptEntry {
    entry(
        format!("{}:use", item_id(item)),
        ts_of(item.get("startedAtMs")),
        TranscriptEntryRole::Assistant,
        vec![TranscriptBlock::ToolUse {
            id: item.get("id").map(string_of),
            input: clip(&stringify(input), MAX_TOOL),
            name,
            sent: None,
            summary,
        }],
    )
}

fn tool_result(item: &Value, content: String, is_error: bool) -> TranscriptEntry {
    let ms = match item.get("completedAtMs") {
        None | Some(Value::Null) => item.get("startedAtMs"),
        at => at,
    };
    entry(
        format!("{}:result", item_id(item)),
        ts_of(ms),
        TranscriptEntryRole::User,
        vec![TranscriptBlock::ToolResult {
            content,
            is_error,
            tool_use_id: item.get("id").map(string_of),
        }],
    )
}

/// `{ ...a, key: v }` for the fields that are there: JSON has no undefined, so a field that is missing stays out.
fn put(o: &mut Map<String, Value>, key: &str, v: Option<&Value>) {
    if let Some(v) = v {
        o.insert(key.into(), v.clone());
    }
}

fn changes_of(item: &Value) -> Vec<Value> {
    item.get("changes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn file_change_input(item: &Value) -> Map<String, Value> {
    let changes = changes_of(item)
        .iter()
        .map(|c| {
            let mut o = Map::new();
            put(&mut o, "path", c.get("path"));
            put(&mut o, "kind", c.get("kind").and_then(|k| k.get("type")));
            put(&mut o, "move_path", move_path_of(c));
            put(&mut o, "diff", c.get("diff"));
            Value::Object(o)
        })
        .collect();
    let mut o = Map::new();
    o.insert("changes".into(), Value::Array(changes));
    o
}

/// The paths of the files a change changes, as `String(path)`.
fn paths_of(item: &Value) -> Vec<String> {
    changes_of(item).iter().map(|c| text_of(c.get("path"))).collect()
}

/// Where an update moves its file to (`kind.move_path`), when it renames it.
fn move_path_of(change: &Value) -> Option<&Value> {
    change
        .get("kind")
        .and_then(|k| k.get("move_path").or_else(|| k.get("movePath")))
        .filter(|m| !m.is_null())
}

/// The files a change changes as a card names them: `a.txt`, or `a.txt → b.txt` for one it moves.
fn shown_paths_of(item: &Value) -> Vec<String> {
    changes_of(item)
        .iter()
        .map(|c| {
            let path = text_of(c.get("path"));
            match move_path_of(c) {
                Some(to) => format!("{path} → {}", text_of(Some(to))),
                None => path,
            }
        })
        .collect()
}

fn refused(status: Option<&Value>) -> bool {
    matches!(status.and_then(Value::as_str), Some("failed" | "declined"))
}

/// A call of a tool, in the terms of Claude Code's conversation: the name Claude Code shows for such a tool, its input,
/// and what it worked on (the summary of the call, and of the hooks of its start and end).
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub input: Value,
    summary: String,
    /// Shown as soon as it starts: what it works on is known then.
    shown_at_start: bool,
}

impl ToolCall {
    /// What the hooks of its start and end say it worked on, as those of Claude Code's tools do (hooks.rs).
    pub fn hook_summary(&self) -> String {
        clip(&self.summary, MAX_HOOK_SUMMARY)
    }
}

/// The command as the agent wrote it. Codex runs it with a shell, quoted as one word (`/bin/zsh -lc 'ls -la'`,
/// `/bin/zsh -lc "sed -n '1p' a"`); none for a command quoted otherwise.
pub(crate) fn unwrapped(command: &str) -> Option<String> {
    let (shell, rest) = command.split_once(' ')?;
    if !shell.ends_with("sh") {
        return None;
    }
    let word = rest.strip_prefix("-lc ").or_else(|| rest.strip_prefix("-c "))?;
    if let Some(inner) = word.strip_prefix('\'').and_then(|w| w.strip_suffix('\'')) {
        return (!inner.contains('\'')).then(|| inner.to_string());
    }
    let inner = word.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('"' | '\\' | '$' | '`')) => out.push(e),
                _ => return None,
            },
            '"' | '$' | '`' => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

/// The subagents a call about subagents is about: the ids of their threads.
pub fn agents_of(item: &Value) -> Vec<String> {
    item.get("receiverThreadIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(String::from)
        .collect()
}

/// The tool call an item is; none for the rest (messages, reasoning). A command is Claude Code's Bash, as the agent
/// wrote it; a file change is Codex's apply_patch, about the files it changes; an MCP tool is named as Claude Code
/// names one; starting a subagent is Agent (the other calls about subagents keep Codex's names); a web search is
/// WebSearch, and looking at an image is Read.
pub fn tool_of(item: &Value) -> Option<ToolCall> {
    let s = |k: &str| item.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
    let call = |name: String, input: Map<String, Value>, summary: Option<String>, shown_at_start: bool| {
        let input = Value::Object(input);
        let summary = summary.unwrap_or_else(|| input_summary(Some(&input), usize::MAX));
        Some(ToolCall {
            name,
            input,
            summary,
            shown_at_start,
        })
    };
    let mut input = Map::new();
    match s("type")? {
        "commandExecution" => {
            if let Some(c) = item.get("command") {
                let typed = c.as_str().and_then(unwrapped).map(Value::String);
                input.insert("command".into(), typed.unwrap_or_else(|| c.clone()));
            }
            call("Bash".into(), input, None, true)
        }
        "fileChange" => call(
            "apply_patch".into(),
            file_change_input(item),
            Some(paths_of(item).join(", ")),
            true,
        ),
        "mcpToolCall" => {
            let name = format!("mcp__{}__{}", text_of(item.get("server")), text_of(item.get("tool")));
            let input = match item.get("arguments") {
                Some(Value::Object(a)) => a.clone(),
                _ => input,
            };
            call(name, input, None, true)
        }
        // The model and effort of a subagent are not known until it has started: only what it is asked is shown, so
        // that the call reads the same when it starts and once it has.
        "collabAgentToolCall" if s("tool") == Some("spawnAgent") => {
            put(&mut input, "prompt", s("prompt").map(Value::from).as_ref());
            call("Agent".into(), input, None, true)
        }
        "collabAgentToolCall" => {
            let agents = agents_of(item);
            let summary = s("prompt").map_or_else(|| agents.join(", "), String::from);
            input.insert("agents".into(), json!(agents));
            put(&mut input, "prompt", s("prompt").map(Value::from).as_ref());
            call(text_of(item.get("tool")), input, Some(summary), true)
        }
        // What it searches for is known once it has.
        "webSearch" => {
            put(&mut input, "query", s("query").map(Value::from).as_ref());
            if let Some(Value::Object(action)) = item.get("action") {
                for (k, v) in action.iter().filter(|(k, v)| *k != "type" && !v.is_null()) {
                    input.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            call("WebSearch".into(), input, None, false)
        }
        "imageView" => {
            put(&mut input, "file_path", item.get("path"));
            call("Read".into(), input, None, true)
        }
        _ => None,
    }
}

/// An MCP tool's result: the text it gave, else its structured content, or its error.
fn mcp_result(item: &Value) -> (String, bool) {
    if let Some(message) = item.get("error").and_then(|e| e.get("message")).and_then(Value::as_str) {
        return (message.into(), true);
    }
    let result = item.get("result");
    let texts: Vec<&str> = result
        .and_then(|r| r.get("content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect();
    let text = if texts.is_empty() {
        result
            .and_then(|r| r.get("structuredContent"))
            .filter(|v| !v.is_null())
            .map(stringify)
            .unwrap_or_default()
    } else {
        texts.join("\n")
    };
    (text, refused(item.get("status")))
}

/// What the subagents a call is about did: each one's state, and what it said last.
fn agents_said(item: &Value) -> String {
    item.get("agentsStates")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(id, state)| {
            let status = text_of(state.get("status"));
            match state.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()) {
                Some(m) => format!("{id}: {status}\n{m}"),
                None => format!("{id}: {status}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// A command run with "!" (thread/shellCommand), as Claude Code records one of its shell mode, which the browsers show
/// as such: the command as typed, then what it printed. Codex gives stdout and stderr together; a command that failed
/// has all of it as stderr, as Claude Code records a failed one.
fn user_shell(item: &Value) -> Vec<TranscriptEntry> {
    // Codex runs it wrapped ("/bin/zsh -lc '…'"); its one action holds it as typed.
    let actions = item.get("commandActions").and_then(Value::as_array);
    let command = match actions.map(Vec::as_slice) {
        Some([only]) => only.get("command"),
        _ => item.get("command"),
    }
    .and_then(Value::as_str)
    .unwrap_or("");
    let output = clip(
        item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or(""),
        MAX_TEXT,
    );
    let failed = refused(item.get("status")) || item.get("exitCode").and_then(Value::as_f64).is_some_and(|c| c != 0.0);
    let (stdout, stderr) = if failed {
        ("", output.as_str())
    } else {
        (output.as_str(), "")
    };
    let id = item_id(item);
    let ended = match item.get("completedAtMs") {
        None | Some(Value::Null) => item.get("startedAtMs"),
        at => at,
    };
    vec![
        entry(
            format!("{id}:use"),
            ts_of(item.get("startedAtMs")),
            TranscriptEntryRole::User,
            vec![text_block(format!("<bash-input>{command}</bash-input>"))],
        ),
        entry(
            format!("{id}:result"),
            ts_of(ended),
            TranscriptEntryRole::User,
            vec![text_block(format!(
                "<bash-stdout>{stdout}</bash-stdout><bash-stderr>{stderr}</bash-stderr>"
            ))],
        ),
    ]
}

/// What a tool call gave once it ended, and whether it failed.
fn result_of(item: &Value) -> (String, bool) {
    let status = item.get("status");
    match item.get("type").and_then(Value::as_str) {
        Some("commandExecution") => {
            let exit = item.get("exitCode").and_then(Value::as_f64);
            let output = item.get("aggregatedOutput").and_then(Value::as_str).unwrap_or("");
            (output.into(), refused(status) || exit.is_some_and(|c| c != 0.0))
        }
        Some("fileChange") => (paths_of(item).join("\n"), refused(status)),
        Some("mcpToolCall") => mcp_result(item),
        Some("collabAgentToolCall") => (agents_said(item), refused(status)),
        Some("webSearch") => (
            item.get("results")
                .filter(|r| !r.is_null())
                .map(stringify)
                .unwrap_or_default(),
            false,
        ),
        _ => (String::new(), false),
    }
}

/// Whether a tool call failed (or was declined).
pub fn tool_failed(item: &Value) -> bool {
    result_of(item).1
}

/// The entries of an item. A tool call shows as a call when it starts (or once it has, see tool_of), and with its
/// result when it ends; the rest shows once it is complete. Reasoning is not shown.
pub fn entries_of_item(item: &Value, started: bool) -> Vec<TranscriptEntry> {
    let ts = ts_of(item.get("startedAtMs"));
    let in_progress = started || item.get("status").and_then(Value::as_str) == Some("inProgress");
    // A command run with "!" is recorded once it has ended, as Claude Code records one.
    if item.get("type").and_then(Value::as_str) == Some("commandExecution")
        && item.get("source").and_then(Value::as_str) == Some("userShell")
    {
        if in_progress {
            return Vec::new();
        }
        return user_shell(item);
    }
    if let Some(call) = tool_of(item) {
        if started && !call.shown_at_start {
            return Vec::new();
        }
        let most = if is_on_subtasks(&call.name) {
            MAX_ANSWER_SHOWN
        } else {
            MAX_TOOL
        };
        let use_ = tool_use(item, call.name, &call.input, Some(clip(&call.summary, MAX_SUMMARY)));
        if in_progress {
            return vec![use_];
        }
        let (content, is_error) = result_of(item);
        return vec![use_, tool_result(item, clip(&content, most), is_error)];
    }
    match item.get("type").and_then(Value::as_str) {
        Some("contextCompaction") => {
            if started {
                return Vec::new();
            }
            vec![TranscriptEntry {
                compaction: Some(TranscriptEntryCompaction::Mark),
                ..entry(
                    item_id(item),
                    ts,
                    TranscriptEntryRole::System,
                    vec![text_block("Conversation compacted".into())],
                )
            }]
        }
        Some("userMessage") => {
            if started {
                return Vec::new();
            }
            let content = item
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let text = texts_of(&content);
            // An image sent from Gasho is also mentioned in the text, which shows it as Claude Code's attachments show;
            // one sent otherwise (from Codex's own screen) shows as an image.
            let images = content
                .iter()
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("localImage"))
                .filter_map(|c| c.get("path").and_then(Value::as_str))
                .filter(|path| !text.lines().any(|l| l.trim() == format!("@{path}")))
                .map(|_| TranscriptBlock::Image);
            let blocks: Vec<TranscriptBlock> = (!text.is_empty())
                .then(|| text_block(clip(&text, MAX_TEXT)))
                .into_iter()
                .chain(images)
                .collect();
            if blocks.is_empty() {
                return Vec::new();
            }
            vec![entry(item_id(item), ts, TranscriptEntryRole::User, blocks)]
        }
        // The plan a turn in Plan ends with: Codex asks nothing about it.
        Some("agentMessage" | "plan") => match item.get("text").and_then(Value::as_str) {
            Some(text) if !started && !text.is_empty() => vec![entry(
                item_id(item),
                ts,
                TranscriptEntryRole::Assistant,
                vec![text_block(clip(text, MAX_TEXT))],
            )],
            _ => Vec::new(),
        },
        Some("reasoning") => Vec::new(),
        _ => {
            if started {
                return Vec::new();
            }
            let input: Map<String, Value> = item
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| !matches!(k.as_str(), "type" | "id" | "startedAtMs" | "completedAtMs"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut e = tool_use(item, text_of(item.get("type")), &Value::Object(input), None);
            e.uuid = item_id(item);
            vec![e]
        }
    }
}

/// What the id of the entry with the error that a turn ended with ends in, which tells it from what else gasho-daemon
/// says in a conversation.
pub const TURN_ERROR: &str = ":error";

/// The error that a turn ended with, when the entry is that.
pub fn turn_error(e: &TranscriptEntry) -> Option<&str> {
    match e.blocks.first()? {
        TranscriptBlock::Text { text, .. } if e.role == TranscriptEntryRole::System && e.uuid.ends_with(TURN_ERROR) => {
            Some(text)
        }
        _ => None,
    }
}

/// What a turn's end adds to the conversation: the mark of an interrupted turn, the error of a failed one.
pub fn entries_of_turn_end(turn: &Value) -> Vec<TranscriptEntry> {
    let ts = turn
        .get("completedAt")
        .and_then(Value::as_f64)
        .and_then(|s| ts_of(Some(&json!(s * 1000.0))));
    let id = text_of(turn.get("id"));
    match turn.get("status").and_then(Value::as_str) {
        Some("interrupted") => vec![TranscriptEntry {
            interrupted: Some(true),
            ..entry(
                format!("{id}:interrupted"),
                ts,
                TranscriptEntryRole::User,
                vec![text_block("[Request interrupted by user]".into())],
            )
        }],
        Some("failed") => match error_message(turn) {
            Some(message) => vec![entry(
                format!("{id}{TURN_ERROR}"),
                ts,
                TranscriptEntryRole::System,
                vec![text_block(clip(message, MAX_TEXT))],
            )],
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The message of a turn's error (`turn.error?.message`), when it says one.
pub fn error_message(turn: &Value) -> Option<&str> {
    turn.get("error")
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
}

/// A whole conversation, from its turns and its items (each of them in order).
pub fn transcript_of(turns: &[Value], items: &[(String, Value)]) -> Vec<TranscriptEntry> {
    let mut entries = Vec::new();
    for turn in turns {
        let id = turn.get("id").and_then(Value::as_str);
        for (turn_id, item) in items {
            if Some(turn_id.as_str()) == id {
                entries.extend(entries_of_item(item, false));
            }
        }
        entries.extend(entries_of_turn_end(turn));
    }
    entries
}

/// Whether the text of a message's entry (entries_of_item) is not the whole message.
pub fn was_cut(text: &str) -> bool {
    js_len(text) > MAX_TEXT
}

/// The whole text of an item that is a message, the person's or the agent's.
pub fn whole_text(item: &Value) -> Option<String> {
    match item.get("type").and_then(Value::as_str)? {
        "userMessage" => {
            let content = item.get("content").and_then(Value::as_array)?;
            Some(texts_of(content))
        }
        "agentMessage" | "plan" => item.get("text").and_then(Value::as_str).map(String::from),
        _ => None,
    }
}

/// The texts of a userMessage's content, as the person wrote them: one of a thread that ran over codex-acp has what was
/// told with the message in it.
fn texts_of(content: &[Value]) -> String {
    let texts = content
        .iter()
        .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    crate::g2::simplify::without_note(&texts).into_owned()
}

/// The last thing the agent said in a turn.
pub fn last_agent_text(items: Option<&Value>) -> Option<String> {
    items?
        .as_array()?
        .iter()
        .filter(|i| matches!(i.get("type").and_then(Value::as_str), Some("agentMessage" | "plan")))
        .filter_map(|i| i.get("text").and_then(Value::as_str))
        .rfind(|t| !t.is_empty())
        .map(String::from)
}

pub fn event_summary(text: Option<&str>) -> Option<String> {
    text.filter(|t| !t.is_empty()).map(|t| clip(t, MAX_SUMMARY))
}

/// An approval or a question Codex waits for an answer to.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexRequest {
    /// The JSON-RPC id to answer.
    pub id: Value,
    pub method: String,
    pub params: Map<String, Value>,
    pub info: PermissionRequestInfo,
    /// What "always" is answered with: the allow from now on that Codex offers for this request, when the card can
    /// show what it allows (`info.always` names it). None: "always" cannot be answered.
    pub always_reply: Option<Value>,
}

/// `JSON.stringify(v, null, 2)`.
pub fn stringify_pretty(v: &Value) -> String {
    fn write(v: &Value, depth: usize, out: &mut String) {
        let pad = |d: usize| "  ".repeat(d);
        match v {
            Value::Array(a) if !a.is_empty() => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    out.push_str(&pad(depth + 1));
                    write(x, depth + 1, out);
                }
                out.push('\n');
                out.push_str(&pad(depth));
                out.push(']');
            }
            Value::Object(o) if !o.is_empty() => {
                out.push('{');
                for (i, (k, x)) in o.iter().enumerate() {
                    out.push_str(if i == 0 { "\n" } else { ",\n" });
                    out.push_str(&pad(depth + 1));
                    out.push_str(&stringify(&Value::String(k.clone())));
                    out.push_str(": ");
                    write(x, depth + 1, out);
                }
                out.push('\n');
                out.push_str(&pad(depth));
                out.push('}');
            }
            v => out.push_str(&stringify(v)),
        }
    }
    let mut out = String::new();
    write(v, 0, &mut out);
    out
}

fn asked(params: &Map<String, Value>) -> Vec<Value> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn options_of(q: &Value) -> Vec<Value> {
    q.get("options").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The request as Gasho's cards show it; none for one they cannot answer. `item`: the item it is about, as it started
/// (a file change's request does not say what it changes).
pub fn request_of(
    id: &Value,
    method: &str,
    params: &Map<String, Value>,
    item: Option<&Value>,
    now: i64,
) -> Option<CodexRequest> {
    let reason = params.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty());
    let with_reason = |mut o: Map<String, Value>| {
        if let Some(r) = reason {
            o.insert("reason".into(), json!(r));
        }
        Value::Object(o)
    };
    let info = |tool_name: &str, input: Value, summary: Option<String>| PermissionRequestInfo {
        browser: None,
        always: None,
        answer_as_message: None,
        unanswerable: None,
        screen: None,
        at: Int(now),
        id: format!("codex-{}", string_of(id)),
        input: clip(&stringify_pretty(&input), MAX_TOOL),
        plan: None,
        questions: None,
        summary,
        tool_name: tool_name.into(),
    };
    let (info, always) = match method {
        "item/commandExecution/requestApproval" => {
            let command = params.get("command").and_then(Value::as_str).unwrap_or("");
            let mut o = Map::new();
            o.insert("command".into(), json!(command));
            put(&mut o, "cwd", params.get("cwd"));
            let (always, decision) = command_always(params).unzip();
            // A network approval says where it connects; it may come without a command.
            let summary = network_host(params).map_or_else(|| command.to_string(), |h| format!("{h} への接続"));
            (
                PermissionRequestInfo {
                    always,
                    ..info("Bash", with_reason(o), Some(clip(&summary, MAX_SUMMARY)))
                },
                decision.map(|d| json!({ "decision": d })),
            )
        }
        "item/fileChange/requestApproval" => {
            let summary = item.map(shown_paths_of).unwrap_or_default().join(", ");
            let input = item.map(file_change_input).unwrap_or_default();
            // Only what Codex offers (availableDecisions): Codex 0.162.0 lists none for a file change, so it has no
            // "always". Then only when the card names every file it allows; a root to grant (grantRoot) would allow
            // more than those files.
            let offered = params
                .get("availableDecisions")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|d| d.as_str() == Some("acceptForSession")));
            let files_known = item.is_some_and(|i| {
                let changes = changes_of(i);
                !changes.is_empty() && changes.iter().all(|c| str_field(c, "path").is_some())
            });
            // What the card says of a change whose contents are not known.
            let told = if files_known {
                summary.clone()
            } else {
                let known: Vec<String> = item
                    .map(|i| {
                        changes_of(i)
                            .iter()
                            .zip(shown_paths_of(i))
                            .filter(|(c, _)| str_field(c, "path").is_some())
                            .map(|(_, shown)| shown)
                            .collect()
                    })
                    .unwrap_or_default();
                if known.is_empty() {
                    "中身の分からないファイルの変更".to_string()
                } else {
                    format!("{}、ほかに中身の分からないファイルの変更", known.join(", "))
                }
            };
            let always = (offered && files_known && params.get("grantRoot").is_none_or(Value::is_null))
                .then(|| format!("このセッションの間、{summary}"));
            let decision = always.is_some().then(|| json!({ "decision": "acceptForSession" }));
            (
                PermissionRequestInfo {
                    always,
                    ..info("apply_patch", with_reason(input), Some(clip(&told, MAX_SUMMARY)))
                },
                decision,
            )
        }
        "item/permissions/requestApproval" => {
            let summary = params.get("reason").and_then(Value::as_str).unwrap_or("");
            let mut o = Map::new();
            put(&mut o, "permissions", params.get("permissions"));
            put(&mut o, "cwd", params.get("cwd"));
            let input = with_reason(o);
            // "Always" grants what is asked for the rest of the session: only when the card shows all of it.
            let granted = granted(params);
            let shown_whole = js_len(&stringify_pretty(&input)) <= MAX_TOOL;
            let always = (shown_whole && !granted.is_empty()).then(|| "このセッションの間、要求された権限".to_string());
            let decision = always
                .is_some()
                .then(|| json!({ "permissions": granted, "scope": "session" }));
            (
                PermissionRequestInfo {
                    always,
                    ..info(
                        "Permissions",
                        input,
                        (!summary.is_empty()).then(|| clip(summary, MAX_SUMMARY)),
                    )
                },
                decision,
            )
        }
        "item/tool/requestUserInput" => {
            let questions: Vec<AskedQuestion> = asked(params)
                .iter()
                .map(|q| AskedQuestion {
                    header: str_field(q, "header").map(String::from),
                    multi_select: None,
                    options: options_of(q)
                        .iter()
                        .map(|o| AskedOption {
                            description: str_field(o, "description").map(String::from),
                            label: text_of(o.get("label")),
                            preview: None,
                        })
                        .collect(),
                    question: text_of(q.get("question")),
                })
                .collect();
            // In the order JSON.stringify writes them: question, header, options (label, description).
            let shown: Vec<Value> = questions
                .iter()
                .map(|q| {
                    let mut o = Map::new();
                    o.insert("question".into(), json!(q.question));
                    if let Some(h) = &q.header {
                        o.insert("header".into(), json!(h));
                    }
                    let options: Vec<Value> = q
                        .options
                        .iter()
                        .map(|x| {
                            let mut p = Map::new();
                            p.insert("label".into(), json!(x.label));
                            if let Some(d) = &x.description {
                                p.insert("description".into(), json!(d));
                            }
                            Value::Object(p)
                        })
                        .collect();
                    o.insert("options".into(), Value::Array(options));
                    Value::Object(o)
                })
                .collect();
            let summary = clip(questions.first().map_or("", |q| q.question.as_str()), MAX_SUMMARY);
            (
                PermissionRequestInfo {
                    questions: Some(questions),
                    ..info("AskUserQuestion", json!({ "questions": shown }), Some(summary))
                },
                None,
            )
        }
        _ => return None,
    };
    Some(CodexRequest {
        id: id.clone(),
        method: method.into(),
        params: params.clone(),
        info,
        always_reply: always,
    })
}

/// The allow from now on that Codex offers for a command, as the card names it, and the decision that answers it:
/// the rule Codex proposes for such commands, else not asking again for this command (or this host) in the session.
/// A Codex that does not list what it offers (availableDecisions) offers the rule it proposes, if any.
/// A rule stays in Codex's rules (`~/.codex/rules`) and allows every command that starts so, in every Codex session,
/// Gasho's or not: its name says so, so that it is not taken for one that lasts the session.
fn command_always(params: &Map<String, Value>) -> Option<(String, Value)> {
    let rule = |amendment: Option<&Value>| {
        amendment
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| format!("ずっと・すべての Codex で、「{}」で始まるコマンド", join(a, " ")))
    };
    let Some(offered) = params.get("availableDecisions").and_then(Value::as_array) else {
        let amendment = params.get("proposedExecpolicyAmendment");
        return rule(amendment).map(|r| {
            (
                r,
                json!({ "acceptWithExecpolicyAmendment": { "execpolicy_amendment": amendment } }),
            )
        });
    };
    let by_rule = offered.iter().find_map(|d| {
        rule(
            d.get("acceptWithExecpolicyAmendment")
                .and_then(|a| a.get("execpolicy_amendment")),
        )
        .map(|r| (r, d.clone()))
    });
    by_rule.or_else(|| {
        offered
            .iter()
            .find(|d| d.as_str() == Some("acceptForSession"))
            .map(|d| {
                let host = network_host(params);
                let what = host.map_or_else(|| "同じコマンド".to_string(), |h| format!("{h} への接続"));
                (format!("このセッションの間、{what}"), d.clone())
            })
    })
}

/// The host a command's approval is about, when it asks for a connection to it.
fn network_host(params: &Map<String, Value>) -> Option<&str> {
    params.get("networkApprovalContext").and_then(|n| str_field(n, "host"))
}

/// The permissions a request asks for, as they are granted: those it names.
fn granted(params: &Map<String, Value>) -> Map<String, Value> {
    params
        .get("permissions")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// `a.join(sep)`.
fn join(a: &[Value], sep: &str) -> String {
    a.iter()
        .map(|x| match x {
            Value::Null => String::new(),
            x => string_of(x),
        })
        .collect::<Vec<_>>()
        .join(sep)
}

const NO_ALWAYS: &str = "この確認には「今後も許可」を使えません。";
const CANNOT_ANSWER: &str = "この確認には答えられません。";

/// What to answer a request with, for Gasho's answer; the error when that answer cannot be given to this request.
pub fn reply_of(
    r: &CodexRequest,
    decision: PermissionDecision,
    answers: Option<&[QuestionAnswer]>,
) -> Result<Value, String> {
    use PermissionDecision as D;
    let always = || r.always_reply.clone().ok_or_else(|| NO_ALWAYS.to_string());
    // A decision this version does not know takes the way replyOf of codex-map.ts gives it (as "always" for a
    // command, "decline" for a file change, as "allow" for the rest), as the answers to Claude Code's sessions do.
    match r.method.as_str() {
        "item/commandExecution/requestApproval" => match decision {
            D::Allow => Ok(json!({ "decision": "accept" })),
            D::Deny => Ok(json!({ "decision": "decline" })),
            _ => always(),
        },
        "item/fileChange/requestApproval" => match decision {
            D::Always => always(),
            D::Allow => Ok(json!({ "decision": "accept" })),
            _ => Ok(json!({ "decision": "decline" })),
        },
        "item/permissions/requestApproval" => match decision {
            D::Always => always(),
            D::Deny => Ok(json!({ "permissions": {}, "scope": "turn" })),
            _ => Ok(json!({ "permissions": granted(&r.params), "scope": "turn" })),
        },
        "item/tool/requestUserInput" => {
            if decision == D::Deny {
                return Ok(json!({ "answers": {} }));
            }
            let mut replies = Map::new();
            for (i, q) in asked(&r.params).iter().enumerate() {
                let a = answers.and_then(|a| a.get(i));
                let options = options_of(q);
                let mut chosen: Vec<Value> = a
                    .map(|a| a.picked.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|k| usize::try_from(k.0).ok().and_then(|k| options.get(k)))
                    .filter(|o| !o.is_null())
                    .map(|o| o.get("label").cloned().unwrap_or(Value::Null))
                    .collect();
                if let Some(text) = a
                    .and_then(|a| a.text.as_deref())
                    .map(crate::js::trim)
                    .filter(|t| !t.is_empty())
                {
                    chosen.push(json!(text));
                }
                replies.insert(text_of(q.get("id")), json!({ "answers": chosen }));
            }
            Ok(json!({ "answers": replies }))
        }
        _ => Err(CANNOT_ANSWER.into()),
    }
}

#[cfg(test)]
mod tests;
