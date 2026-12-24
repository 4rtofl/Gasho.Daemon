// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's copy: `codex exec fork <id>` finds the session by its id from any folder, and --ephemeral keeps the copy out
// of ~/.codex (its rollout and its row of threads). Codex has no way to take the tools away: the read-only sandbox
// keeps the copy from changing files.
use super::proc::collect;
use super::{Failed, Job, as_argument, not_answered};

const MISSING: &str = "Codex が見つかりません（gasho-daemon の GASHO_CODEX_BIN）。";
const NO_LOGIN: &str = "このマシンの Codex にログインしてから、もう一度覗いてください（codex login）。";
const NOTHING: &str = "Codex が何も答えませんでした。";

pub(super) fn args(prompt: &str, session_id: &str, model: Option<&str>) -> Vec<String> {
    let prompt = as_argument(prompt);
    let mut args: Vec<String> = [
        "exec",
        "fork",
        session_id,
        &prompt,
        "--ephemeral",
        "--skip-git-repo-check",
        "-c",
        r#"sandbox_mode="read-only""#,
        "-c",
        r#"approval_policy="never""#,
    ]
    .map(String::from)
    .into();
    if let Some(model) = model {
        // A string of TOML, which JSON's is too.
        args.extend(["-c".into(), format!("model={}", serde_json::Value::from(model))]);
    }
    args
}

/// The line of Codex's stderr that says why it failed: the last that says it is an error, else the last.
fn why_of(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines
        .iter()
        .rfind(|l| l.to_ascii_lowercase().contains("error"))
        .or(lines.last())
        .map(|l| l.chars().take(200).collect())
}

/// Asks a copy of the session in the copy's folder, and gives its answer (its last message, on stdout).
pub(super) async fn ask(job: &Job) -> Result<String, Failed> {
    let args = args(&job.prompt, &job.session_id, job.model.as_deref());
    // Its stdin is empty: Codex waits for more of the prompt on an open one.
    let ended = collect(&job.spec, &job.session_id, args, &job.dir, &job.halt, MISSING).await?;
    if ended.code != Some(0) {
        let why = why_of(&ended.stderr);
        let said = why.as_deref().unwrap_or_default().to_ascii_lowercase();
        if ["not logged in", "401", "unauthorized"]
            .iter()
            .any(|s| said.contains(s))
        {
            return Err(Failed::say(NO_LOGIN));
        }
        return Err(not_answered(why.as_deref()));
    }
    let text = ended.stdout.trim();
    if text.is_empty() {
        return Err(Failed::say(NOTHING));
    }
    Ok(text.into())
}
