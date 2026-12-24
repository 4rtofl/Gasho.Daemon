// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's copy: `codex exec fork <id>` finds the session by its id from any folder, and --ephemeral keeps the copy out
// of ~/.codex (its rollout and its row of threads). The question may be a plugin's own, so the copy gets no tool that
// reads files, runs commands or reaches a server: Codex has no one switch for that, so each is turned off (TOOLS_OFF),
// and so is each MCP server of the person's by its name. Codex 0.170.0 then gives the model no tool, but for some
// models (as gpt-5.5) `apply_patch`, which the read-only sandbox refuses.
use serde::Deserialize;

use super::proc::collect;
use super::{Failed, Job, as_argument, not_answered};

const MISSING: &str = "Codex が見つかりません（gasho-daemon の GASHO_CODEX_BIN）。";
const NO_LOGIN: &str = "このマシンの Codex にログインしてから、もう一度覗いてください（codex login）。";
const NOTHING: &str = "Codex が何も答えませんでした。";

/// What gives the copy tools, turned off in its config, along with the person's hooks, as Claude Code's are. A Codex
/// that does not know a feature only warns of it.
const TOOLS_OFF: [&str; 22] = [
    "features.shell_tool=false",
    "features.unified_exec=false",
    "features.view_image=false",
    "features.apps=false",
    "features.browser_use=false",
    "features.browser_use_external=false",
    "features.computer_use=false",
    "features.in_app_browser=false",
    "features.image_generation=false",
    "features.multi_agent=false",
    "features.multi_agent_v2=false",
    "features.plugins=false",
    "features.remote_plugin=false",
    "features.tool_suggest=false",
    "features.skill_search=false",
    "features.goals=false",
    "features.sleep_tool=false",
    "features.code_mode_host=false",
    "features.hooks=false",
    "agents.enabled=false",
    "tools.experimental_request_user_input.enabled=false",
    r#"web_search="disabled""#,
];

fn tools_off() -> impl Iterator<Item = String> {
    TOOLS_OFF.iter().flat_map(|c| ["-c".to_string(), (*c).to_string()])
}

/// A row of `codex mcp list --json`.
#[derive(Deserialize)]
struct McpServer {
    name: String,
}

/// The names of the MCP servers Codex would start.
async fn mcp_servers(job: &Job) -> Result<Vec<String>, Failed> {
    let args = ["mcp", "list", "--json"]
        .map(String::from)
        .into_iter()
        .chain(tools_off());
    let ended = collect(&job.spec, &job.session_id, args.collect(), &job.dir, &job.halt, MISSING).await?;
    if ended.code != Some(0) {
        return Err(why_failed(&ended.stderr));
    }
    // Not known: the copy would have their tools, so it does not run.
    let servers: Vec<McpServer> =
        serde_json::from_str(&ended.stdout).map_err(|e| Failed::log("could not read Codex's MCP servers", e))?;
    Ok(servers.into_iter().map(|s| s.name).collect())
}

pub(super) fn args(prompt: &str, session_id: &str, model: Option<&str>, mcp_servers: &[String]) -> Vec<String> {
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
    args.extend(tools_off());
    if !mcp_servers.is_empty() {
        // One table, which is merged into the person's: a name may have dots. A string of TOML, which JSON's is too.
        let off: Vec<String> = mcp_servers
            .iter()
            .map(|name| format!("{}={{enabled=false}}", serde_json::Value::from(name.as_str())))
            .collect();
        args.extend(["-c".into(), format!("mcp_servers={{{}}}", off.join(","))]);
    }
    if let Some(model) = model {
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

/// What the person is told when Codex ended with an error.
fn why_failed(stderr: &str) -> Failed {
    let why = why_of(stderr);
    let said = why.as_deref().unwrap_or_default().to_ascii_lowercase();
    if ["not logged in", "401", "unauthorized"]
        .iter()
        .any(|s| said.contains(s))
    {
        return Failed::say(NO_LOGIN);
    }
    not_answered(why.as_deref())
}

/// Asks a copy of the session in the copy's folder, and gives its answer (its last message, on stdout).
pub(super) async fn ask(job: &Job) -> Result<String, Failed> {
    let servers = mcp_servers(job).await?;
    let args = args(&job.prompt, &job.session_id, job.model.as_deref(), &servers);
    // Its stdin is empty: Codex waits for more of the prompt on an open one.
    let ended = collect(&job.spec, &job.session_id, args, &job.dir, &job.halt, MISSING).await?;
    if ended.code != Some(0) {
        return Err(why_failed(&ended.stderr));
    }
    let text = ended.stdout.trim();
    if text.is_empty() {
        return Err(Failed::say(NOTHING));
    }
    Ok(text.into())
}
