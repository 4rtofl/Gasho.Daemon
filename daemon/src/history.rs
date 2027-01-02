// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conversations Claude Code keeps for a folder, which Gasho can open again (session.history and session.resume):
// conversationFacts and pastConversations of transcript.ts. Codex's are its threads (codex_sessions.rs), listed with
// them here.
use std::collections::HashSet;
use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::LazyLock;

use gasho_protocol::{AgentKind, Int, PastConversation};
use regex::Regex;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// How much of a transcript is read for its folder and first message, and for its latest name and title.
const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;
/// How many transcripts one listing reads at most: those of other folders under the same directory name count too.
const MAX_READ: usize = 200;
/// How many conversations one listing gives at most.
pub const HISTORY_LIMIT: usize = 30;
/// Why a conversation of session.history cannot be opened again: neither Claude Code nor Codex has it.
pub const NO_RECORD: &str = "この会話の記録が見つかりません。";

/// Claude Code cuts a longer directory name to this many characters, and adds "-" and a hash.
const DIR_NAME_MAX: usize = 200;

/// Claude Code's directory for a folder's transcripts (~/.claude/projects/<this>), before it is cut (DIR_NAME_MAX): what
/// is not a letter or a digit becomes "-" (one per UTF-16 unit, as JavaScript's replace counts them).
pub fn project_dir_name(folder: &str) -> String {
    folder
        .chars()
        .flat_map(|c| {
            let n = if c.is_ascii_alphanumeric() { 0 } else { c.len_utf16() };
            if n == 0 { vec![c] } else { vec!['-'; n] }
        })
        .collect()
}

/// Whether the directory `name` may hold transcripts of the folder whose directory name is `dir_name` (with
/// `subfolders`, also of the folders inside it). The hash of a name that was cut is not looked at: how it is made
/// differs between versions of Claude Code.
fn may_hold(name: &str, dir_name: &str, subfolders: bool) -> bool {
    let follows = |start: &str| name.strip_prefix(start).is_some_and(|rest| rest.starts_with('-'));
    name == dir_name
        || (subfolders && follows(dir_name))
        || (dir_name.len() > DIR_NAME_MAX && follows(&dir_name[..DIR_NAME_MAX]))
}

pub(crate) async fn read_range(file: &Path, start: u64, length: u64) -> std::io::Result<Vec<u8>> {
    let mut f = tokio::fs::File::open(file).await?;
    f.seek(std::io::SeekFrom::Start(start)).await?;
    let mut buf = Vec::with_capacity(length as usize);
    f.take(length).read_to_end(&mut buf).await?;
    Ok(buf)
}

/// The records in what was read: a line cut at the edge of what was read, or not JSON, is passed over.
fn records(bytes: &[u8]) -> Vec<Value> {
    String::from_utf8_lossy(bytes)
        .split('\n')
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(Value::is_object)
        .collect()
}

macro_rules! re {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("a pattern"));
        &*RE
    }};
}

/// The text of a message the person typed: not a tool's result, nor what Claude Code adds on its own.
fn typed_text(rec: &Value) -> Option<String> {
    if rec.get("type").and_then(Value::as_str) != Some("user")
        || rec.get("isMeta") == Some(&Value::Bool(true))
        || rec.get("isSidechain") == Some(&Value::Bool(true))
    {
        return None;
    }
    let content = rec.get("message").and_then(|m| m.get("content"));
    plain(&match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    match b.get("text") {
                        None | Some(Value::Null) => String::new(),
                        Some(t) => crate::js::string_of(t),
                    }
                } else {
                    String::new()
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    })
}

/// A message as one line, without tags; None if nothing is left.
fn plain(text: &str) -> Option<String> {
    let no_tags = re!(r"<[^>]+>").replace_all(text, " ");
    let squeezed = re!(r"\s+").replace_all(&no_tags, " ");
    let plain = crate::js::trim(&squeezed);
    (!plain.is_empty()).then(|| plain.to_string())
}

/// A title as a past conversation of Codex has it: as one line, without tags, its first 80 characters; None if nothing
/// is left.
pub(crate) fn one_line(text: &str) -> Option<String> {
    plain(text).map(|p| clip_chars(&p, 80))
}

/// The first `max` characters (code points) of a text, with "…" when it was longer.
fn clip_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

/// What a conversation is: its folder and its title.
#[derive(Clone, Debug, PartialEq)]
pub struct ConversationFacts {
    pub cwd: String,
    pub title: Option<String>,
}

/// A transcript's folder (the `cwd` its records give) and its title: the name given with /rename, else the title
/// Claude Code gave it, else the start of its first message. None for a transcript with no message in what is read.
pub async fn conversation_facts(file: &Path) -> std::io::Result<Option<ConversationFacts>> {
    let size = tokio::fs::metadata(file).await?.len();
    let mut all = records(&read_range(file, 0, size.min(HEAD_BYTES)).await?);
    let tail_start = HEAD_BYTES.max(size.saturating_sub(TAIL_BYTES));
    if size > tail_start {
        all.extend(records(&read_range(file, tail_start, size - tail_start).await?));
    }
    let Some(cwd) = all
        .iter()
        .filter_map(|r| r.get("cwd").and_then(Value::as_str))
        .find(|c| Path::new(c).is_absolute())
        .map(String::from)
    else {
        return Ok(None);
    };
    let kind = |r: &Value| r.get("type").and_then(Value::as_str).map(String::from);
    if !all
        .iter()
        .any(|r| matches!(kind(r).as_deref(), Some("user" | "assistant")))
    {
        return Ok(None);
    }
    let mut custom = None;
    let mut ai = None;
    for r in &all {
        let field = |k: &str| {
            r.get(k)
                .and_then(Value::as_str)
                .map(crate::js::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
        };
        match kind(r).as_deref() {
            Some("custom-title") => custom = field("customTitle").or(custom),
            Some("ai-title") => ai = field("aiTitle").or(ai),
            _ => {}
        }
    }
    let first = all.iter().find_map(typed_text);
    let title = custom.or(ai).or_else(|| first.map(|f| clip_chars(&f, 80)));
    Ok(Some(ConversationFacts { cwd, title }))
}

/// The conversations Claude Code keeps for `folder` (with `subfolders`, also for the folders inside it), except the
/// `open` ones, the latest first, at most `limit`. A transcript's folder is the one its records give: the directory's
/// name only narrows the search, as "/a/b-c" and "/a/b/c" have the same one.
pub async fn past_conversations(
    claude_dir: &Path,
    folder: &str,
    subfolders: bool,
    open: &HashSet<String>,
    limit: usize,
) -> Vec<PastConversation> {
    let projects = claude_dir.join("projects");
    let dir_name = project_dir_name(folder);
    let Ok(mut dirs) = tokio::fs::read_dir(&projects).await else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf, f64)> = Vec::new();
    while let Ok(Some(d)) = dirs.next_entry().await {
        let name = d.file_name().to_string_lossy().into_owned();
        if !d.file_type().await.is_ok_and(|t| t.is_dir()) || !may_hold(&name, &dir_name, subfolders) {
            continue;
        }
        let Ok(mut inside) = tokio::fs::read_dir(d.path()).await else {
            continue;
        };
        while let Ok(Some(f)) = inside.next_entry().await {
            let file_name = f.file_name().to_string_lossy().into_owned();
            let Some(session_id) = file_name.strip_suffix(".jsonl") else {
                continue;
            };
            if open.contains(session_id) {
                continue;
            }
            let file = f.path();
            let Ok(stat) = tokio::fs::metadata(&file).await else {
                continue;
            };
            if !stat.is_file() {
                continue;
            }
            let mtime = stat
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
            files.push((session_id.to_string(), file, mtime));
        }
    }
    files.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut out = Vec::new();
    for (session_id, file, mtime) in files.into_iter().take(MAX_READ) {
        if out.len() >= limit {
            break;
        }
        let Ok(Some(facts)) = conversation_facts(&file).await else {
            continue;
        };
        if !in_folder(&facts.cwd, folder, subfolders) {
            continue;
        }
        out.push(PastConversation {
            agent: None,
            cwd: facts.cwd,
            last_activity_at: Int(mtime.round() as i64),
            session_id,
            title: facts.title,
        });
    }
    out
}

/// Whether a conversation that ran in `cwd` is one of `folder`'s (with `subfolders`, also of the folders inside it).
pub fn in_folder(cwd: &str, folder: &str, subfolders: bool) -> bool {
    if cwd == folder {
        return true;
    }
    let prefix = if folder.ends_with(MAIN_SEPARATOR) {
        folder.to_string()
    } else {
        format!("{folder}{MAIN_SEPARATOR}")
    };
    subfolders && cwd.starts_with(&prefix)
}

/// A thread of Codex (one of thread/list's) as a past conversation: its name, else its first message.
pub fn codex_conversation(thread: &Value) -> Option<PastConversation> {
    let text = |k: &str| thread.get(k).and_then(Value::as_str);
    let title = text("name")
        .map(crate::js::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .or_else(|| text("preview").and_then(plain).map(|p| clip_chars(&p, 80)));
    Some(PastConversation {
        agent: Some(AgentKind::Codex),
        cwd: text("cwd")?.into(),
        last_activity_at: Int(thread.get("updatedAt").and_then(Value::as_i64).unwrap_or(0) * 1000),
        session_id: text("id")?.into(),
        title,
    })
}

/// Claude Code's and Codex's conversations together, the latest first, at most `limit`.
pub fn merged(mut claude: Vec<PastConversation>, codex: Vec<PastConversation>, limit: usize) -> Vec<PastConversation> {
    claude.extend(codex);
    claude.sort_by_key(|a| std::cmp::Reverse(a.last_activity_at.0));
    claude.truncate(limit);
    claude
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::here;
    use serde_json::json;

    #[tokio::test]
    async fn past_conversations_a_folders_by_the_folder_their_records_give_the_latest_first_with_their_name_or_title() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = tmp.path();
        let app = &*here("/w/app");
        let (web, beside) = (&*here("/w/app/web"), &*here("/w/app-x"));
        let write = |folder: &str, id: &str, records: Vec<Value>, mtime: u64| {
            let dir = claude.join("projects").join(project_dir_name(folder));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join(format!("{id}.jsonl"));
            let text: Vec<String> = records.iter().map(Value::to_string).collect();
            std::fs::write(&file, format!("{}\n", text.join("\n"))).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(mtime))
                .unwrap();
        };
        let said = |cwd: &str, text: &str| json!({ "type": "user", "cwd": cwd, "message": { "role": "user", "content": text } });
        write(
            app,
            "named",
            vec![
                said(app, "最初の発言"),
                json!({ "type": "ai-title", "aiTitle": "題" }),
                json!({ "type": "custom-title", "customTitle": "付けた名前" }),
            ],
            100,
        );
        write(
            app,
            "titled",
            vec![
                said(app, "最初の発言"),
                json!({ "type": "ai-title", "aiTitle": "Claude Code の題" }),
            ],
            300,
        );
        write(
            app,
            "untitled",
            vec![
                json!({ "type": "user", "cwd": app, "isMeta": true, "message": { "content": "<command-name>/x</command-name>" } }),
                said(app, "<b>直して</b> ください"),
            ],
            200,
        );
        write(web, "inside", vec![said(web, "画面")], 400);
        // "/w/app-x" has the same directory name as "/w/app/x": its records tell them apart.
        write(beside, "other", vec![said(beside, "別の worktree")], 500);
        write(
            app,
            "empty",
            vec![json!({ "type": "file-history-snapshot", "cwd": app })],
            600,
        );
        write(app, "running", vec![said(app, "動いている")], 700);

        let open: HashSet<String> = ["running".to_string()].into();
        let top = past_conversations(claude, app, false, &open, HISTORY_LIMIT).await;
        assert_eq!(
            top.iter()
                .map(|c| (c.session_id.as_str(), c.title.as_deref().unwrap_or("")))
                .collect::<Vec<_>>(),
            [
                ("titled", "Claude Code の題"),
                ("untitled", "直して ください"),
                ("named", "付けた名前"),
            ]
        );
        let all = past_conversations(claude, app, true, &open, HISTORY_LIMIT).await;
        assert_eq!(
            all.iter()
                .map(|c| format!("{} {}", c.session_id, c.cwd))
                .collect::<Vec<_>>(),
            [("inside", web), ("titled", app), ("untitled", app), ("named", app)]
                .map(|(id, cwd)| format!("{id} {cwd}"))
        );
        assert_eq!(all[0].last_activity_at, Int(400_000));
    }

    #[tokio::test]
    async fn a_folder_with_a_long_path_has_its_conversations_and_not_those_of_folders_cut_to_the_same_name() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = here(format!("/w/{}", "long/".repeat(50)).trim_end_matches('/'));
        // As Claude Code 2.1.357 names it: the first 200 characters, "-", and a hash of the whole path.
        let name = project_dir_name(&folder);
        let cut = &name[..200];
        let write = |hash: &str, id: &str, cwd: &str| {
            let dir = tmp.path().join("projects").join(format!("{cut}-{hash}"));
            std::fs::create_dir_all(&dir).unwrap();
            let said = json!({ "type": "user", "cwd": cwd, "message": { "role": "user", "content": "やあ" } });
            std::fs::write(dir.join(format!("{id}.jsonl")), format!("{said}\n")).unwrap();
        };
        write("i537gd", "own", &folder);
        write("k2m9xa", "inside", &format!("{folder}{MAIN_SEPARATOR}web"));
        write("p04zrt", "other", &format!("{folder}-2"));
        for (subfolders, expected) in [(false, &["own"][..]), (true, &["inside", "own"][..])] {
            let mut ids: Vec<String> =
                past_conversations(tmp.path(), &folder, subfolders, &HashSet::new(), HISTORY_LIMIT)
                    .await
                    .into_iter()
                    .map(|c| c.session_id)
                    .collect();
            ids.sort();
            assert_eq!(ids, expected);
        }
    }

    #[test]
    fn a_folders_directory_name_has_a_dash_for_each_utf16_unit_that_is_not_a_letter_or_a_digit() {
        assert_eq!(project_dir_name("/home/rg/a.b_c"), "-home-rg-a-b-c");
        assert_eq!(project_dir_name("/x/日本"), "-x---");
        assert_eq!(project_dir_name("/x/😀"), "-x---");
    }
}
