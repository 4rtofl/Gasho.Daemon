// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Claude Code's copy: `claude -p --resume <id> --fork-session` looks for the transcript among those of the folder it
// runs in, so a link to the session's transcript is put in the copy's folder of ~/.claude/projects/.
// --no-session-persistence keeps the copy's own transcript from being written, and `--tools ""` takes its tools away: it
// carries on the session's conversation, and could otherwise go on with its work.
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::proc::collect;
use super::{Failed, Job, as_argument, first_line, is_model, not_answered};
use crate::history::{project_dir_name, read_range};
use crate::transcript::find_transcript;

const MISSING: &str = "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。";
const NO_TRANSCRIPT: &str = "このセッションの会話の記録が見つかりません。";
const NO_LOGIN: &str =
    "このマシンの Claude Code にログインしてから、もう一度覗いてください（claude を開いて /login）。";
const NOTHING: &str = "Claude Code が何も答えませんでした。";

/// How much of the end of the transcript is read for its model: it can be hundreds of MB.
const TAIL_BYTES: u64 = 256 * 1024;

/// The transcript of the session: where the folder's name says, else in any folder of projects/ (Claude Code shortens
/// the name of a long path).
async fn transcript_of(job: &Job) -> Option<PathBuf> {
    let usual = job
        .claude_dir
        .join("projects")
        .join(project_dir_name(&job.cwd))
        .join(format!("{}.jsonl", job.session_id));
    if tokio::fs::metadata(&usual).await.is_ok_and(|m| m.is_file()) {
        return Some(usual);
    }
    find_transcript(&job.claude_dir, &job.session_id).await
}

/// The model of the transcript's last reply (`message.model`), None when its end has none.
async fn last_model(file: &Path) -> std::io::Result<Option<String>> {
    let size = tokio::fs::metadata(file).await?.len();
    let start = size.saturating_sub(TAIL_BYTES);
    let tail = read_range(file, start, size - start).await?;
    let text = String::from_utf8_lossy(&tail);
    Ok(text
        .lines()
        .rev()
        .filter(|l| l.contains("\"assistant\"") && l.contains("\"model\""))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == "assistant")
        // "<synthetic>": a message Claude Code wrote itself (an error, an interruption), not a model's.
        .find_map(|m| m["message"]["model"].as_str().filter(|m| is_model(m)).map(String::from)))
}

/// Claude Code's arguments: the copy of the session, without tools, hooks, MCP servers, skills or a saved session, so
/// that it only answers.
fn args(prompt: &str, session_id: &str, model: Option<&str>, effort: &str) -> Vec<String> {
    let prompt = as_argument(prompt);
    let mut args = vec![
        "-p",
        &prompt,
        "--resume",
        session_id,
        "--fork-session",
        "--no-session-persistence",
        "--tools",
        "",
    ];
    if let Some(model) = model {
        args.extend(["--model", model]);
    }
    args.extend([
        "--effort",
        effort,
        "--output-format",
        "json",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ]);
    args.into_iter().map(String::from).collect()
}

/// Whether Claude Code says to log in ("Not logged in · Please run /login"): asking again does not help.
fn asks_for_login(why: &str) -> bool {
    why.match_indices("/login")
        .any(|(at, m)| !why[at + m.len()..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

fn failed(why: Option<String>) -> Failed {
    match why {
        Some(why) if asks_for_login(&why) => Failed::say(NO_LOGIN),
        why => not_answered(why.as_deref()),
    }
}

/// Asks a copy of the session in the copy's folder, and gives its answer.
pub(super) async fn ask(job: &Job) -> Result<String, Failed> {
    let transcript = transcript_of(job).await.ok_or_else(|| Failed::say(NO_TRANSCRIPT))?;
    let model = match &job.model {
        Some(m) => Some(m.clone()),
        None => last_model(&transcript)
            .await
            .map_err(|e| Failed::log("could not read the transcript of a session", e))?,
    };
    let project = job
        .claude_dir
        .join("projects")
        .join(project_dir_name(&job.dir.to_string_lossy()));
    job.mark(|left| left.claude_project = Some(project.clone()))?;
    let link = project.join(format!("{}.jsonl", job.session_id));
    std::fs::create_dir(&project)
        .and_then(|()| std::os::unix::fs::symlink(&transcript, link))
        .map_err(|e| Failed::log("could not link the transcript of a session", e))?;

    let args = args(&job.prompt, &job.session_id, model.as_deref(), &job.effort);
    let ended = collect(&job.spec, &job.session_id, args, &job.dir, &job.halt, MISSING).await?;
    // A Claude Code that fails (not logged in, a usage limit) exits with 1 and says why in its JSON on stdout.
    let Some(out) = serde_json::from_str::<Value>(&ended.stdout)
        .ok()
        .filter(Value::is_object)
    else {
        return Err(failed(first_line(&ended.stderr).or_else(|| first_line(&ended.stdout))));
    };
    let text = out["result"].as_str().unwrap_or_default().trim();
    if out["is_error"] == true || ended.code != Some(0) {
        return Err(failed(first_line(text).or_else(|| first_line(&ended.stderr))));
    }
    if text.is_empty() {
        return Err(Failed::say(NOTHING));
    }
    Ok(text.into())
}
