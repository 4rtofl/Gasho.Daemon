// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Resolves bare `#number` references in a message to their GitHub repository (`owner/repo`) from preceding
// conversation context and known repositories using Claude Code's Haiku (`github.refs.resolve`;
// 4rtofl/Gasho.Epic#2117, 4rtofl/Gasho.Daemon#588).
//
// Runs Claude Code in the same isolated way as `turn_titles.rs`: `--model haiku`, no tools, no MCP servers, hooks
// disabled, no session persistence, inside a private folder under `plugin_data_dir`. Results are cached in memory and
// persisted per session under `state_dir/github-ref-resolutions/<sessionId>.json` so redisplaying a message does not
// invoke Haiku again.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{GitHubRefContextTurn, GitHubRefContextTurnRole, GitHubRefRepo, Int, ResolvedGitHubRef};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, watch};

use crate::claude_tmp::is_session_id;
use crate::js;
use crate::log;
use crate::plan_usage::{Ask, run_claude};
use crate::util::aside;

#[cfg(all(test, unix))]
mod tests;

/// How many bare `#number` items one `github.refs.resolve` may ask at most.
pub const MAX_NUMBERS: usize = 20;
const MAX_TEXT_CHARS: usize = 8_000;
const MAX_CONTEXT_TURNS: usize = 10;
const MAX_CONTEXT_TURN_CHARS: usize = 1_500;
const MAX_REPOS: usize = 100;
/// How long Haiku may take for one resolution request: gasho-hub waits 35 s.
const RUN: Duration = Duration::from_secs(30);
/// Maximum number of concurrent Haiku subprocesses run for ref resolution.
const MAX_CONCURRENT_RUNS: usize = 4;

const SYSTEM: &str = "You resolve bare GitHub issue/PR numbers (like `#123`) in a chat message to their `owner/repo` \
based on the conversation context and known repositories. \
Answer with JSON only, nothing else: {\"results\": {\"<number>\": {\"owner\": \"...\", \"repo\": \"...\"} or null}}. \
For each requested number, identify which repository's GitHub issue or pull request it refers to. \
Return null for a number if it is NOT a GitHub issue/PR reference (for example a list item `#1`, heading/step number, \
hex color code, or footnote) or if its repository cannot be reasonably determined. \
Prefer a repository explicitly discussed in the preceding turns or target message over the session default repository.";

/// Claude Code's arguments: Haiku, no tool, no MCP server, hooks disabled, conversation not saved.
fn args() -> [&'static str; 14] {
    [
        "-p",
        "--model",
        "haiku",
        "--output-format",
        "json",
        "--no-session-persistence",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--strict-mcp-config",
        "--tools",
        "",
        "--disable-slash-commands",
        "--system-prompt",
        SYSTEM,
    ]
}

/// Parameters for one `github.refs.resolve` request.
#[derive(Clone, Copy)]
pub struct ResolveRequest<'a> {
    pub session_id: &'a str,
    pub message_key: &'a str,
    pub text: &'a str,
    pub numbers: &'a [Int],
    pub context: &'a [GitHubRefContextTurn],
    pub default_repo: Option<&'a GitHubRefRepo>,
    pub repos: &'a [GitHubRefRepo],
}

type InFlight = Shared<BoxFuture<'static, Result<Vec<ResolvedGitHubRef>, String>>>;

#[derive(Default)]
struct Cache {
    /// Cached results by session_id -> cache_key -> resolved refs.
    sessions: HashMap<String, HashMap<String, Vec<ResolvedGitHubRef>>>,
    /// In-flight Haiku runs keyed by `(session_id, cache_key)` to deduplicate concurrent requests.
    running: HashMap<(String, String), (u64, InFlight)>,
    serial: u64,
}

/// Resolves bare `#number` references with Haiku and caches results in memory and per session file.
pub struct GitHubRefResolver {
    dir: PathBuf,
    /// Where Claude Code runs: a folder gasho-daemon does not list sessions of.
    cwd: PathBuf,
    cache: Arc<Mutex<Cache>>,
    /// Caps concurrent Haiku subprocesses so opening a long history cannot flood the host.
    limit: Arc<Semaphore>,
    stopped: watch::Sender<bool>,
    run: Duration,
}

impl GitHubRefResolver {
    pub fn new(dir: PathBuf, cwd: PathBuf) -> Self {
        Self {
            dir,
            cwd,
            cache: Arc::new(Mutex::new(Cache::default())),
            limit: Arc::new(Semaphore::new(MAX_CONCURRENT_RUNS)),
            stopped: watch::channel(false).0,
            run: RUN,
        }
    }

    /// Resolves each bare `#number` in `req` using memory/session cache, or Haiku on a miss.
    pub async fn resolve(
        &self,
        claude: &str,
        req: &ResolveRequest<'_>,
        env: &[(String, String)],
    ) -> Result<Vec<ResolvedGitHubRef>, String> {
        if req.session_id.is_empty() || req.message_key.is_empty() {
            return Err("セッションまたはメッセージの指定が正しくありません。".into());
        }
        if req.numbers.is_empty() || req.numbers.len() > MAX_NUMBERS {
            return Err(format!(
                "github.refs.resolve は 1〜{MAX_NUMBERS} 件の番号で頼んでください。"
            ));
        }
        let mut unique: Vec<Int> = Vec::with_capacity(req.numbers.len());
        for &n in req.numbers {
            if n.0 < 1 || n.0 > i32::MAX as i64 {
                return Err("Issue・PR の番号が正しくありません。".into());
            }
            if !unique.contains(&n) {
                unique.push(n);
            }
        }

        let key = cache_key(req, &unique);
        let in_flight = {
            let mut cache = self.cache.lock().unwrap();
            let dir = &self.dir;
            let entries = cache
                .sessions
                .entry(req.session_id.to_owned())
                .or_insert_with(|| saved(dir, req.session_id));
            if let Some(hit) = entries.get(&key) {
                return Ok(hit.clone());
            }
            let run_key = (req.session_id.to_owned(), key.clone());
            if let Some((_, existing)) = cache.running.get(&run_key) {
                existing.clone()
            } else {
                cache.serial += 1;
                let serial = cache.serial;
                let batch = self.start(claude, req, &unique, env, key, serial);
                cache.running.insert(run_key, (serial, batch.clone()));
                batch
            }
        };
        in_flight.await
    }

    fn start(
        &self,
        claude: &str,
        req: &ResolveRequest<'_>,
        numbers: &[Int],
        env: &[(String, String)],
        cache_key: String,
        serial: u64,
    ) -> InFlight {
        let claude = claude.to_owned();
        let cwd = self.cwd.clone();
        let dir = self.dir.clone();
        let env = env.to_vec();
        let input = prompt_for_haiku(req, numbers);
        let numbers = numbers.to_vec();
        let session_id = req.session_id.to_owned();
        let cache = self.cache.clone();
        let limit = self.limit.clone();
        let run = self.run;
        let mut stopped = self.stopped.subscribe();

        let task = tokio::spawn(async move {
            let permit = tokio::select! {
                p = limit.acquire_owned() => p.ok(),
                _ = stopped.wait_for(|&s| s) => None,
            };
            let result = match permit {
                Some(_permit) => ask_haiku(&claude, &cwd, &env, &input, &numbers, run, stopped).await,
                None => Err("gasho-daemon の終了により文脈推定を中断しました。".into()),
            };
            let mut guard = cache.lock().unwrap();
            let run_key = (session_id.clone(), cache_key.clone());
            if guard.running.get(&run_key).is_some_and(|(s, _)| *s == serial) {
                guard.running.remove(&run_key);
            }
            if let Ok(resolved) = &result {
                let entries = guard
                    .sessions
                    .entry(session_id.clone())
                    .or_insert_with(|| saved(&dir, &session_id));
                entries.insert(cache_key, resolved.clone());
                if let Some(file) = session_file(&dir, &session_id)
                    && let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| save(&file, entries))
                {
                    log!("could not save github ref resolutions of {session_id} {e}");
                }
            }
            result
        });
        async move {
            task.await
                .unwrap_or_else(|e| Err(format!("文脈からリポジトリを推定できませんでした：{e}")))
        }
        .boxed()
        .shared()
    }

    /// Stops any in-flight Haiku runs (gasho-daemon is stopping).
    pub fn stop(&self) {
        self.stopped.send_replace(true);
    }
}

/// The file of a session's cached resolutions: safe session ids only (UUID or plain alphanumeric/`-`/`_`).
fn session_file(dir: &Path, session_id: &str) -> Option<PathBuf> {
    let plain = (1..=128).contains(&session_id.len())
        && session_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
    (is_session_id(session_id) || plain).then(|| dir.join(format!("{session_id}.json")))
}

fn saved(dir: &Path, session_id: &str) -> HashMap<String, Vec<ResolvedGitHubRef>> {
    session_file(dir, session_id)
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(file: &Path, entries: &HashMap<String, Vec<ResolvedGitHubRef>>) -> std::io::Result<()> {
    let text = serde_json::to_string(entries)?;
    let tmp = file.with_extension("json.tmp");
    crate::terminal::write_private(&tmp, &text)
        .and_then(|()| std::fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Deterministic cache key combining `message_key` and a hash of the resolution inputs.
fn cache_key(req: &ResolveRequest<'_>, numbers: &[Int]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(req.message_key.as_bytes());
    hasher.update([0]);
    hasher.update(req.text.as_bytes());
    hasher.update([0]);
    for n in numbers {
        hasher.update(n.0.to_le_bytes());
    }
    hasher.update([0]);
    if let Some(d) = req.default_repo {
        hasher.update(d.owner.to_lowercase().as_bytes());
        hasher.update(b"/");
        hasher.update(d.repo.to_lowercase().as_bytes());
    }
    hasher.update([0]);
    for r in req.repos.iter().take(MAX_REPOS) {
        hasher.update(r.owner.to_lowercase().as_bytes());
        hasher.update(b"/");
        hasher.update(r.repo.to_lowercase().as_bytes());
        hasher.update([0]);
    }
    let ctx_start = req.context.len().saturating_sub(MAX_CONTEXT_TURNS);
    for turn in &req.context[ctx_start..] {
        let role = match turn.role {
            GitHubRefContextTurnRole::User => "user",
            GitHubRefContextTurnRole::Assistant => "assistant",
            GitHubRefContextTurnRole::Unrecognized => "other",
        };
        hasher.update(role.as_bytes());
        hasher.update([0]);
        hasher.update(turn.text.as_bytes());
        hasher.update([0]);
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("{}:{hex}", req.message_key)
}

fn clip_text(text: &str, max_chars: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return text.to_owned();
    }
    let half = max_chars / 2;
    format!(
        "{}\n…\n{}",
        String::from_utf16_lossy(&units[..half]),
        String::from_utf16_lossy(&units[units.len() - half..])
    )
}

fn prompt_for_haiku(req: &ResolveRequest<'_>, numbers: &[Int]) -> String {
    let mut out = String::new();
    if let Some(d) = req.default_repo {
        out.push_str(&format!("<default_repo>{}/{}</default_repo>\n", d.owner, d.repo));
    }
    if !req.repos.is_empty() {
        out.push_str("<known_repos>\n");
        for r in req.repos.iter().take(MAX_REPOS) {
            out.push_str(&format!("- {}/{}\n", r.owner, r.repo));
        }
        out.push_str("</known_repos>\n");
    }
    if !req.context.is_empty() {
        out.push_str("<context>\n");
        let start = req.context.len().saturating_sub(MAX_CONTEXT_TURNS);
        for turn in &req.context[start..] {
            let role = match turn.role {
                GitHubRefContextTurnRole::User => "user",
                GitHubRefContextTurnRole::Assistant => "assistant",
                GitHubRefContextTurnRole::Unrecognized => "other",
            };
            out.push_str(&format!(
                "<turn role=\"{role}\">\n{}\n</turn>\n",
                clip_text(&turn.text, MAX_CONTEXT_TURN_CHARS)
            ));
        }
        out.push_str("</context>\n");
    }
    out.push_str(&format!(
        "<message>\n{}\n</message>\n",
        clip_text(req.text, MAX_TEXT_CHARS)
    ));
    let nums: Vec<String> = numbers.iter().map(|n| n.0.to_string()).collect();
    out.push_str(&format!("<numbers>{}</numbers>\n", nums.join(", ")));
    out
}

async fn ask_haiku(
    claude: &str,
    cwd: &Path,
    env: &[(String, String)],
    input: &str,
    numbers: &[Int],
    run: Duration,
    stopped: watch::Receiver<bool>,
) -> Result<Vec<ResolvedGitHubRef>, String> {
    if let Err(e) = tokio::fs::create_dir_all(cwd).await {
        log!("could not prepare folder for github ref resolve {e}");
        return Err(format!("文脈推定の作業フォルダーを用意できませんでした：{e}"));
    }
    let args = args();
    let ask = Ask {
        args: &args,
        input,
        is_answer: |line| result_of(line).is_some(),
    };
    let asked = run_claude(claude, cwd, env, ask, run, stopped).await;
    if asked.spawn_error.as_deref() == Some("ENOENT") {
        return Err("Claude Code が見つからないため、文脈からリポジトリを推定できませんでした。".into());
    }
    if asked.killed {
        return Err("文脈からのリポジトリ推定が時間内に終わりませんでした。".into());
    }
    let parsed = asked.answer.as_deref().and_then(|line| parse_answer(line, numbers));
    match parsed {
        Some(resolved) => Ok(resolved),
        None => {
            let why = js::trim(&asked.stderr).lines().next().unwrap_or("").to_string();
            log!(
                "Haiku could not resolve github refs (killed {}, code {:?}, {}) {why}",
                asked.killed,
                asked.code,
                asked.spawn_error.as_deref().unwrap_or("started"),
                why = aside(why)
            );
            Err("Haiku の応答からリポジトリを推定できませんでした。".into())
        }
    }
}

fn result_of(line: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(line).ok()?;
    (v.get("type").and_then(Value::as_str) == Some("result")).then_some(v)
}

fn is_valid_repo(owner: &str, repo: &str) -> bool {
    static OWNER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9-]{0,38}$").unwrap());
    static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]{1,100}$").unwrap());
    OWNER.is_match(owner) && REPO.is_match(repo) && repo != "." && repo != ".."
}

fn parse_answer(line: &str, numbers: &[Int]) -> Option<Vec<ResolvedGitHubRef>> {
    let v = result_of(line)?;
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let text = v.get("result").and_then(Value::as_str)?;
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    let answer: Value = serde_json::from_str(json).ok()?;
    let map = answer.get("results").and_then(Value::as_object)?;
    let resolved = numbers
        .iter()
        .map(|&number| {
            let key = number.0.to_string();
            let repo = map
                .get(&key)
                .or_else(|| map.get(&format!("#{key}")))
                .and_then(parse_repo);
            ResolvedGitHubRef { number, repo }
        })
        .collect();
    Some(resolved)
}

fn parse_repo(v: &Value) -> Option<GitHubRefRepo> {
    let obj = v.as_object()?;
    let owner = js::trim(obj.get("owner").and_then(Value::as_str)?);
    let repo = js::trim(obj.get("repo").and_then(Value::as_str)?);
    is_valid_repo(owner, repo).then(|| GitHubRefRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}
