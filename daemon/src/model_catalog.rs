// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The models Claude Code offers an account (4rtofl/Gasho.Epic#1159), as its SDK's initialize reply lists them: Claude
// Code is started in print mode with the account's CLAUDE_CONFIG_DIR, is sent one initialize request on stdin, which is
// then closed, and answers with `models` before it ends. No model is asked anything, so it uses nothing of the plan's
// usage. It starts without hooks (whose SessionEnd would reach gasho-daemon as a session that never was), without MCP
// servers, and keeps no transcript. The models are kept by account in accounts.rs.
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::time::Duration;

use gasho_protocol::{CatalogModel, EffortLevel, SessionModel};
use serde_json::{Value, json};

/// The models of Claude Code's /model picker by the value `--model` and `/model` take: the aliases.
pub const ALIASES: [&str; 5] = ["default", "opus", "fable", "sonnet", "haiku"];

/// The id of gasho-daemon's initialize request, which its answer carries back.
pub(crate) const REQUEST_ID: &str = "gasho-model-catalog";

/// How Claude Code is started to answer it.
pub const ARGS: [&str; 10] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--strict-mcp-config",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

/// How long it is given to answer (it takes about a second).
const TIMEOUT: Duration = Duration::from_secs(30);

/// The longest value of a model taken.
const MAX_VALUE: usize = 200;

/// The line sent to Claude Code's stdin.
pub fn request() -> String {
    let r = json!({ "type": "control_request", "request_id": REQUEST_ID, "request": { "subtype": "initialize" } });
    format!("{r}\n")
}

/// The alias a model is, when it is one of the /model picker's five.
pub fn alias(model: &SessionModel) -> Option<&'static str> {
    ALIASES.iter().copied().find(|a| *a == model.as_str())
}

/// Whether a model's value is one `--model` and `/model` can be given: an alias or a model's ID ("claude-mythos-5-2",
/// "claude-opus-4-6[1m]"). Not one that is empty, would be read as an option, or has a blank or another character.
pub fn is_value(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= MAX_VALUE
        && !v.starts_with('-')
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:[]@/".contains(&b))
}

/// The effort level that the model `id` runs at when none is asked for or saved, which the reply does not tell (as of
/// Claude Code 2.1.358): <https://code.claude.com/docs/en/model-config>, "Adjust effort level". None for one that has
/// no levels, or that the page does not name.
pub fn default_effort(id: &str) -> Option<EffortLevel> {
    let mut parts = id.trim_end_matches("[1m]").strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let major: u32 = parts.next()?.parse().ok()?;
    // "claude-opus-5-20260101" has a date there.
    let minor = parts.next().and_then(|n| n.parse::<u32>().ok()).filter(|n| *n < 100);
    match (family, (major, minor.unwrap_or(0))) {
        ("opus" | "sonnet", version) if version >= (5, 5) => Some(EffortLevel::Medium),
        ("fable", (5, 2)) | ("haiku", (5, 5)) => Some(EffortLevel::Medium),
        ("opus", (4, 7)) => Some(EffortLevel::Xhigh),
        ("opus", (4, 6 | 8) | (5, 0)) | ("sonnet", (4, 6) | (5, 0)) | ("fable", (5, 0 | 1)) => Some(EffortLevel::High),
        _ => None,
    }
}

/// One of the reply's `models` as Gasho tells it. None without a value `--model` can take, or without a name.
fn model_of(m: &Value) -> Option<CatalogModel> {
    let text = |k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let value = text("value").filter(|v| is_value(v))?;
    let display_name = text("displayName")?;
    // supportedEffortLevels, as far as Gasho knows the levels; none for a model that says it takes no effort.
    let levels: Vec<EffortLevel> = m
        .get("supportedEffortLevels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| serde_json::from_value::<EffortLevel>(l.clone()).ok())
        .filter(|l| *l != EffortLevel::Unrecognized)
        .collect();
    let takes_effort = m.get("supportsEffort").and_then(Value::as_bool) != Some(false);
    let yes = |k: &str| (m.get(k) == Some(&Value::Bool(true))).then_some(true);
    Some(CatalogModel {
        description: text("description"),
        display_name,
        effort_levels: (takes_effort && !levels.is_empty()).then_some(levels),
        fast: yes("supportsFastMode"),
        overflow: yes("overflow"),
        resolved_model: text("resolvedModel"),
        value,
    })
}

/// The models of Claude Code's answer to gasho-daemon's initialize request, in Claude Code's order, among the lines of
/// its output (a JSON message each). None when no line answers it, or the answer has no model.
pub fn catalog_of(stdout: &str) -> Option<Vec<CatalogModel>> {
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let r = &v["response"];
        if v["type"] != "control_response" || r["request_id"] != REQUEST_ID {
            continue;
        }
        if r["subtype"] != "success" {
            return None;
        }
        let mut out: Vec<CatalogModel> = Vec::new();
        for m in r["response"]["models"].as_array().into_iter().flatten() {
            if let Some(m) = model_of(m)
                && !out.iter().any(|o| o.value == m.value)
            {
                out.push(m);
            }
        }
        return (!out.is_empty()).then_some(out);
    }
    None
}

/// Whether an account offered `models` is taken to be in the Cyber Verification Program (4rtofl/Gasho.Epic#1442): it is
/// offered a model of Claude Mythos, which every tier of the program includes and other accounts are not offered.
pub fn has_mythos(models: &[CatalogModel]) -> bool {
    let mythos = |id: &str| id.starts_with("claude-mythos");
    models
        .iter()
        .any(|m| mythos(&m.value) || m.resolved_model.as_deref().is_some_and(mythos))
}

/// Makes the empty folder an agent is asked in for the models it offers.
pub fn make_folder(dir: &Path) -> Result<(), String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("cannot make {} {e}", dir.display()))
}

/// Asks Claude Code (`bin`, with the account's `env`) for the models it offers, in the empty folder `cwd`.
pub async fn read(bin: &str, env: &[(String, String)], cwd: &Path) -> Result<Vec<CatalogModel>, String> {
    make_folder(cwd)?;
    let request = request();
    let stdout =
        match crate::accounts::command_with(bin, &ARGS, env, TIMEOUT, Some(cwd), Some(request.as_bytes())).await {
            Ok(out) => out,
            // It may answer and still end with another code.
            Err(e) if catalog_of(&e.stdout).is_some() => e.stdout,
            Err(e) => {
                let why = crate::js::trim(if e.stderr.is_empty() { &e.message } else { &e.stderr }).to_string();
                return Err(why.lines().next().unwrap_or_default().to_string());
            }
        };
    catalog_of(&stdout).ok_or_else(|| "Claude Code did not answer with its models".to_string())
}

#[cfg(test)]
pub(crate) mod tests;
