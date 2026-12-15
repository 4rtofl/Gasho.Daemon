// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Claude.ai plan's usage limits (plan-usage.ts), read through Claude Code as its /usage reads them, for the footer
// of Gasho's session screen (usage.get). A Claude Code started with -p and stream-json input answers the Agent SDK's
// control request get_usage with them, without any message to the model (no tokens used). Unlike the status line's
// rate_limits (SessionInfo.limits), they hold the weekly limits of single models (Fable, …).
//
// It runs in a folder of its own inside the plugins' data folder, where gasho-daemon does not take a Claude Code for a
// session. get_usage is experimental: only the fields read here are relied on, and an answer without them is "could
// not read", so that the screen falls back to what the status line reported.
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use gasho_protocol::{Int, PlanUsage, PlanUsageModelsItem, PlanUsageWindow};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use crate::js;
use crate::util::now_ms;

/// The two requests, a line each: the SDK's handshake, then get_usage without the scan of local transcripts.
const INIT: &str = r#"{"type":"control_request","request_id":"init","request":{"subtype":"initialize"}}"#;
const USAGE: &str =
    r#"{"type":"control_request","request_id":"usage","request":{"subtype":"get_usage","skip_behaviors":true}}"#;

/// Claude Code's arguments. Its hooks are off: else the SessionStart and SessionEnd hooks of the person's settings and
/// plugins would run at every read. --bare would not read Claude Code's login (OAuth).
const ARGS: [&str; 9] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];

/// A result is told again for this long: get_usage starts a Claude Code, and the limits change slowly.
const KEEP_MS: i64 = 30_000;
/// How long Claude Code may take to answer: a few seconds on a Mac at rest, up to a minute on one under heavy load.
const RUN: Duration = Duration::from_secs(90);
/// After SIGTERM, Claude Code gets this long before SIGKILL.
const KILL: Duration = Duration::from_secs(5);

fn window_of(v: Option<&Value>) -> Option<PlanUsageWindow> {
    let w = v?.as_object()?;
    let percent = w.get("utilization")?.as_f64().filter(|p| p.is_finite())?;
    let resets_at = w.get("resets_at").and_then(Value::as_str).and_then(js::date_parse);
    Some(PlanUsageWindow {
        percent,
        resets_at: resets_at.map(Int),
    })
}

/// The answer to get_usage, if this line of what Claude Code printed (stream-json: a message per line) is it.
fn answer_of(line: &str) -> Option<Value> {
    if !line.contains("\"usage\"") {
        return None;
    }
    let m: Value = serde_json::from_str(line).ok()?;
    let res = m.get("response")?;
    (m.get("type").and_then(Value::as_str) == Some("control_response")
        && res.get("request_id").and_then(Value::as_str) == Some("usage"))
    .then(|| res.clone())
}

/// The limits in what Claude Code printed, or why there are none (in words for the person).
pub fn usage_of(stdout: &str, now: i64) -> Result<PlanUsage, String> {
    for line in stdout.split('\n') {
        let Some(res) = answer_of(line) else { continue };
        if res.get("subtype").and_then(Value::as_str) != Some("success") {
            let why = match res.get("error") {
                Some(Value::String(e)) => {
                    let units: Vec<u16> = e.encode_utf16().take(200).collect();
                    String::from_utf16_lossy(&units)
                }
                _ => "Claude Code がエラーを返しました".into(),
            };
            return Err(format!("使用量の上限を読めませんでした（{why}）。"));
        }
        let r = res.get("response").filter(|r| !r.is_null());
        let field = |k: &str| r.and_then(|r| r.get(k));
        if field("rate_limits_available") == Some(&Value::Bool(false)) {
            return Ok(PlanUsage {
                at: Int(now),
                available: false,
                five_hour: None,
                seven_day: None,
                seven_day_sonnet: None,
                models: Vec::new(),
                account: None,
            });
        }
        let rl = match field("rate_limits") {
            Some(rl @ (Value::Object(_) | Value::Array(_))) => rl,
            _ => return Err("使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。".into()),
        };
        let five_hour = window_of(rl.get("five_hour"));
        let seven_day = window_of(rl.get("seven_day"));
        // /usage shows the Sonnet week on these plans only, and when the plan is not known.
        let sonnet_plan = matches!(field("subscription_type"), None | Some(Value::Null))
            || matches!(field("subscription_type").and_then(Value::as_str), Some("max" | "team"));
        let seven_day_sonnet = if sonnet_plan {
            window_of(rl.get("seven_day_sonnet"))
        } else {
            None
        };
        let mut models = Vec::new();
        for s in rl.get("model_scoped").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = s.get("display_name").and_then(Value::as_str) else {
                continue;
            };
            let name = js::trim(name);
            if let (false, Some(w)) = (name.is_empty(), window_of(Some(s))) {
                let units: Vec<u16> = name.encode_utf16().take(40).collect();
                models.push(PlanUsageModelsItem {
                    name: String::from_utf16_lossy(&units),
                    percent: w.percent,
                    resets_at: w.resets_at,
                });
            }
        }
        if five_hour.is_none() && seven_day.is_none() && seven_day_sonnet.is_none() && models.is_empty() {
            return Err("使用量の上限を読めませんでした（答えに上限がありませんでした）。".into());
        }
        return Ok(PlanUsage {
            at: Int(now),
            available: true,
            five_hour,
            seven_day,
            seven_day_sonnet,
            models,
            account: None,
        });
    }
    Err("使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。".into())
}

/// What a run of Claude Code gave.
#[derive(Debug, Default)]
pub struct Asked {
    /// Its answer (a line of its output), once it printed one.
    pub answer: Option<String>,
    pub stderr: String,
    /// It had not answered within the time.
    pub killed: bool,
    /// Its exit code once it ended without answering.
    pub code: Option<i32>,
    /// The code of the error that kept it from starting ("ENOENT").
    pub spawn_error: Option<String>,
}

/// The name of an error that keeps a command from starting, as Node.js names it.
fn errno_name(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT".into(),
        Some(libc::EACCES) => "EACCES".into(),
        Some(libc::ENOEXEC) => "ENOEXEC".into(),
        Some(libc::ENOTDIR) => "ENOTDIR".into(),
        Some(libc::EISDIR) => "EISDIR".into(),
        Some(libc::EPERM) => "EPERM".into(),
        Some(n) => format!("E{n}"),
        None => "UNKNOWN".into(),
    }
}

fn kill_group(pid: u32, sig: i32) {
    // SAFETY: kill(2) of the process group of a child that this process started; it only sends a signal.
    unsafe { libc::kill(-(pid as i32), sig) };
}

/// Waits until the reader is stopped.
async fn until_stopped(stopped: &mut watch::Receiver<bool>) {
    if stopped.wait_for(|s| *s).await.is_err() {
        // The reader is gone: nothing stops this one any more.
        std::future::pending::<()>().await;
    }
}

/// Runs Claude Code with the two requests on its stdin and gives its answer to get_usage (see run_claude).
async fn ask_claude(
    claude: &str,
    cwd: &std::path::Path,
    env: &[(String, String)],
    run: Duration,
    stopped: watch::Receiver<bool>,
) -> Asked {
    let input = format!("{INIT}\n{USAGE}\n");
    let ask = Ask {
        args: &ARGS,
        input: &input,
        is_answer: |line| answer_of(line).is_some(),
    };
    run_claude(claude, cwd, env, ask, run, stopped).await
}

/// What a run of Claude Code is for: its arguments, what is written on its stdin, and which line of its output is the
/// answer.
pub(crate) struct Ask<'a> {
    pub args: &'a [&'a str],
    pub input: &'a str,
    pub is_answer: fn(&str) -> bool,
}

/// Claude Code with gasho-daemon's environment and an account's `env`.
fn claude_command(claude: &str, env: &[(String, String)]) -> Command {
    let mut c = Command::new(claude);
    // The default account's login, as the sessions have it (not gasho-daemon's own CLAUDE_CONFIG_DIR).
    c.env_remove("CLAUDE_CONFIG_DIR");
    // An API connection's (a turn's title): gasho-daemon's own login would go to its URL.
    if crate::accounts::is_api_env(env) {
        for k in crate::accounts::OTHER_LOGINS {
            c.env_remove(k);
        }
    }
    c.envs(env.iter().map(|(k, v)| (k, v)));
    c
}

/// Runs Claude Code with `ask.input` on its stdin and gives its answer as soon as it prints it: it takes seconds more
/// to end, which it does by itself once it has answered (its stdin is closed). Its process group gets SIGTERM, then
/// SIGKILL, if it still runs `run` after its start, or when the reader is stopped (`stopped`); the answer is then
/// "killed" at once.
pub(crate) async fn run_claude(
    claude: &str,
    cwd: &std::path::Path,
    env: &[(String, String)],
    ask: Ask<'_>,
    run: Duration,
    mut stopped: watch::Receiver<bool>,
) -> Asked {
    let mut c = claude_command(claude, env);
    c.args(ask.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A group of its own, so that what it starts is stopped with it.
        .process_group(0);
    let mut child = match c.spawn() {
        Ok(child) => child,
        Err(e) => {
            return Asked {
                spawn_error: Some(errno_name(&e)),
                ..Asked::default()
            };
        }
    };
    let pid = child.id().unwrap_or(0);
    if let Some(mut stdin) = child.stdin.take() {
        // It may end before it has read all of its stdin.
        let _ = stdin.write_all(ask.input.as_bytes()).await;
    }
    let stderr = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let stderr = stderr.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = err.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let mut s = stderr.lock().unwrap();
                if s.len() < 64 * 1024 {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        });
    }
    let stdout = child.stdout.take();
    let answer = async {
        let mut lines = BufReader::new(stdout?).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if (ask.is_answer)(&line) {
                return Some(line);
            }
        }
        None
    };
    let deadline = tokio::time::Instant::now() + run;
    let mut asked = Asked::default();
    tokio::select! {
        biased;
        () = until_stopped(&mut stopped) => asked.killed = true,
        result = tokio::time::timeout_at(deadline, answer) => match result {
            Ok(Some(line)) => asked.answer = Some(line),
            // It ended (or closed its output) without answering.
            Ok(None) => tokio::select! {
                biased;
                () = until_stopped(&mut stopped) => asked.killed = true,
                ended = tokio::time::timeout_at(deadline, child.wait()) => match ended {
                    Ok(Ok(status)) => asked.code = status.code(),
                    _ => asked.killed = true,
                },
            },
            Err(_) => asked.killed = true,
        },
    }
    asked.stderr = stderr.lock().unwrap().clone();
    // It is stopped once the time is up or the reader is stopped, also after it has answered; and it is waited for,
    // not to stay a zombie.
    tokio::spawn(async move {
        let ended = tokio::select! {
            biased;
            ended = tokio::time::timeout_at(deadline, child.wait()) => ended.is_ok(),
            () = until_stopped(&mut stopped) => false,
        };
        if !ended {
            kill_group(pid, libc::SIGTERM);
            if tokio::time::timeout(KILL, child.wait()).await.is_err() {
                kill_group(pid, libc::SIGKILL);
                let _ = child.wait().await;
            }
        }
    });
    asked
}

/// Why Claude Code gave no answer, for the person.
fn failure(a: &Asked) -> String {
    if a.killed {
        return "使用量の上限を、時間内に読めませんでした。".into();
    }
    if a.code == Some(127) || a.spawn_error.as_deref() == Some("ENOENT") {
        return "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。".into();
    }
    // The code of the error that kept it from starting, such as EACCES for a file that may not be run.
    if let Some(code) = &a.spawn_error {
        return format!("Claude Code を起動できませんでした（gasho-daemon の GASHO_CLAUDE_BIN、{code}）。");
    }
    let first = js::trim(&a.stderr).split('\n').next().unwrap_or("");
    let units: Vec<u16> = first.encode_utf16().take(200).collect();
    let why = String::from_utf16_lossy(&units);
    if why.is_empty() {
        "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。".into()
    } else {
        format!("使用量の上限を読めませんでした（{why}）。")
    }
}

type Running = Shared<BoxFuture<'static, Result<PlanUsage, String>>>;

#[derive(Default)]
struct ReaderState {
    last: Option<PlanUsage>,
    running: Option<(u64, Running)>,
    runs: u64,
}

/// Reads the limits of each account at most once every KEEP_MS: asks that come while Claude Code is being asked get the
/// same answer, so that several browsers do not start several Claude Codes.
pub struct PlanUsageReader {
    /// The time now, in ms (the tests set it).
    now: fn() -> i64,
    claude: String,
    /// Where Claude Code runs: a folder gasho-daemon does not list sessions of.
    dir: PathBuf,
    /// By account id (accounts.rs).
    state: Mutex<HashMap<String, ReaderState>>,
    /// How long Claude Code may take to answer (`RUN`).
    run: Duration,
    /// Set when gasho-daemon stops: a read under way, and any later one, ends at once and Claude Code is stopped.
    stopped: watch::Sender<bool>,
}

impl PlanUsageReader {
    pub fn new(claude: String, dir: PathBuf) -> Self {
        PlanUsageReader {
            now: now_ms,
            claude,
            dir,
            state: Mutex::new(HashMap::new()),
            run: RUN,
            stopped: watch::channel(false).0,
        }
    }

    /// The limits of the account `account`, read with Claude Code run with `env` besides gasho-daemon's environment
    /// (the account's CLAUDE_CONFIG_DIR), or why they could not be read (in words for the person).
    pub async fn read(&self, account: &str, env: Vec<(String, String)>) -> Result<PlanUsage, String> {
        let now = self.now;
        let (run, fut) = {
            let mut all = self.state.lock().unwrap();
            let s = all.entry(account.to_string()).or_default();
            if let Some(last) = &s.last
                && now() - last.at.0 < KEEP_MS
            {
                return Ok(last.clone());
            }
            match &s.running {
                Some((run, fut)) => (*run, fut.clone()),
                None => {
                    s.runs += 1;
                    let (claude, dir, run, stopped, account) = (
                        self.claude.clone(),
                        self.dir.clone(),
                        self.run,
                        self.stopped.subscribe(),
                        account.to_string(),
                    );
                    let fut = async move {
                        tokio::fs::create_dir_all(&dir).await.map_err(|e| {
                            crate::log!("could not read the plan's usage limits {e}");
                            "使用量の上限を読めませんでした。".to_string()
                        })?;
                        let asked = ask_claude(&claude, &dir, &env, run, stopped).await;
                        match asked.answer {
                            Some(answer) => usage_of(&answer, now()).map(|u| PlanUsage {
                                account: Some(account),
                                ..u
                            }),
                            None => Err(failure(&asked)),
                        }
                    }
                    .boxed()
                    .shared();
                    s.running = Some((s.runs, fut.clone()));
                    (s.runs, fut)
                }
            }
        };
        let r = fut.await;
        let mut all = self.state.lock().unwrap();
        let s = all.entry(account.to_string()).or_default();
        if s.running.as_ref().is_some_and(|(n, _)| *n == run) {
            s.running = None;
            if let Ok(u) = &r {
                s.last = Some(u.clone());
            }
        }
        r
    }

    /// Stops a read under way (gasho-daemon is stopping).
    pub fn stop(&self) {
        self.stopped.send_replace(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(response: Value) -> String {
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": "usage", "response": response}}).to_string()
    }

    #[test]
    fn limits_of_the_answer() {
        let line = answer(json!({
            "subscription_type": "max",
            "rate_limits": {
                "five_hour": {"utilization": 12.5, "resets_at": "2026-12-01T10:00:00.123456+00:00"},
                "seven_day": {"utilization": 40},
                "seven_day_sonnet": {"utilization": 3, "resets_at": "nope"},
                "model_scoped": [{"display_name": " Fable ", "utilization": 7}, {"display_name": "", "utilization": 1}, {"utilization": 2}]
            }
        }));
        let u = usage_of(&format!("{{\"type\":\"system\"}}\n{line}\n"), 5).unwrap();
        assert_eq!(u.at, Int(5));
        assert!(u.available);
        assert_eq!(
            u.five_hour.as_ref().map(|w| (w.percent, w.resets_at)),
            Some((12.5, Some(Int(1_796_119_200_123))))
        );
        assert_eq!(
            u.seven_day.as_ref().map(|w| (w.percent, w.resets_at)),
            Some((40.0, None))
        );
        assert_eq!(u.seven_day_sonnet.as_ref().map(|w| w.percent), Some(3.0));
        assert_eq!(u.models.len(), 1);
        assert_eq!(u.models[0].name, "Fable");
        // The Sonnet week on the plans /usage shows it for.
        let pro = answer(
            json!({"subscription_type": "pro", "rate_limits": {"seven_day": {"utilization": 1}, "seven_day_sonnet": {"utilization": 2}}}),
        );
        assert!(usage_of(&pro, 0).unwrap().seven_day_sonnet.is_none());
        let none = answer(json!({"rate_limits_available": false}));
        assert!(!usage_of(&none, 0).unwrap().available);
    }

    #[test]
    fn why_not() {
        let err = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "usage", "error": "boom"}}).to_string();
        assert_eq!(
            usage_of(&err, 0).unwrap_err(),
            "使用量の上限を読めませんでした（boom）。"
        );
        assert_eq!(
            usage_of(&answer(json!({"rate_limits": null})), 0).unwrap_err(),
            "使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。"
        );
        assert_eq!(
            usage_of(&answer(json!({"rate_limits": {}})), 0).unwrap_err(),
            "使用量の上限を読めませんでした（答えに上限がありませんでした）。"
        );
        assert_eq!(
            usage_of("", 0).unwrap_err(),
            "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。"
        );
        let a = Asked {
            spawn_error: Some("ENOENT".into()),
            ..Asked::default()
        };
        assert_eq!(
            failure(&a),
            "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。"
        );
        let a = Asked {
            code: Some(1),
            stderr: "\n  bad login\nmore".into(),
            ..Asked::default()
        };
        assert_eq!(failure(&a), "使用量の上限を読めませんでした（bad login）。");
        // plan-usage.test.ts:209.
        let a = Asked {
            spawn_error: Some("EACCES".into()),
            ..Asked::default()
        };
        assert_eq!(
            failure(&a),
            "Claude Code を起動できませんでした（gasho-daemon の GASHO_CLAUDE_BIN、EACCES）。"
        );
        let a = Asked {
            killed: true,
            ..Asked::default()
        };
        assert_eq!(failure(&a), "使用量の上限を、時間内に読めませんでした。");
        let a = Asked {
            code: Some(0),
            ..Asked::default()
        };
        assert_eq!(
            failure(&a),
            "使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。"
        );
    }

    /// A Claude Code that never answers: it starts a child and writes its own pid and the child's to files of
    /// `dir`, and with `stays` it does not end on SIGTERM.
    fn silent_claude(dir: &std::path::Path, stays: bool) -> String {
        let script = dir.join("claude");
        let trap = if stays { "trap '' TERM\n" } else { "" };
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\n{trap}echo $$ > '{d}/pid'\nsleep 600 &\necho $! > '{d}/child'\nwait\n",
                d = dir.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script.to_string_lossy().into()
    }

    async fn pid_in(file: std::path::PathBuf) -> i32 {
        for _ in 0..100 {
            if let Some(pid) = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse().ok()) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no pid in {}", file.display());
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: kill(2) with signal 0 only asks whether the process is there.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    async fn until_gone(pids: &[i32], within: Duration) {
        let end = tokio::time::Instant::now() + within;
        while pids.iter().any(|p| alive(*p)) {
            assert!(tokio::time::Instant::now() < end, "still running: {pids:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    // 4rtofl/Gasho.Epic#715
    #[test]
    fn an_api_connection_s_claude_code_takes_none_of_gasho_daemon_s_own_logins() {
        let given = |env: &[(&str, &str)]| {
            let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            let c = claude_command("claude", &env);
            c.as_std()
                .get_envs()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.map(|v| v.to_string_lossy().into_owned()),
                    )
                })
                .collect::<HashMap<_, _>>()
        };
        let api = given(&[
            ("CLAUDE_CONFIG_DIR", "/s/accounts/claude/a"),
            ("ANTHROPIC_BASE_URL", "https://api.example.com"),
            ("ANTHROPIC_AUTH_TOKEN", "sk-gasho-test"),
        ]);
        assert_eq!(api["ANTHROPIC_API_KEY"], None);
        assert_eq!(api["CLAUDE_CODE_OAUTH_TOKEN"], None);
        assert_eq!(api["CLAUDE_CONFIG_DIR"].as_deref(), Some("/s/accounts/claude/a"));
        assert_eq!(api["ANTHROPIC_AUTH_TOKEN"].as_deref(), Some("sk-gasho-test"));
        // Another account's goes on as before.
        let other = given(&[("CLAUDE_CONFIG_DIR", "/s/accounts/claude/b")]);
        assert!(!other.contains_key("ANTHROPIC_API_KEY") && !other.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
        assert_eq!(given(&[])["CLAUDE_CONFIG_DIR"], None);
    }

    #[tokio::test]
    async fn claude_code_and_what_it_started_are_stopped_when_it_does_not_answer_in_time() {
        // plan-usage.test.ts:137.
        let dir = tempfile::tempdir().unwrap();
        let claude = silent_claude(dir.path(), false);
        let asked = ask_claude(
            &claude,
            dir.path(),
            &[],
            Duration::from_millis(1500),
            watch::channel(false).1,
        )
        .await;
        assert!(asked.killed);
        assert_eq!(asked.answer, None);
        let child = pid_in(dir.path().join("child")).await;
        until_gone(&[child], Duration::from_secs(3)).await;
    }

    #[tokio::test]
    async fn stopping_the_reader_ends_a_read_at_once_and_stops_claude_code_with_sigkill_when_sigterm_does_not() {
        // plan-usage.test.ts:150 and the end of 209.
        let dir = tempfile::tempdir().unwrap();
        let mut r = PlanUsageReader::new(silent_claude(dir.path(), true), dir.path().join("_usage"));
        r.run = Duration::from_secs(60);
        let r = Arc::new(r);
        let reading = tokio::spawn({
            let r = r.clone();
            async move { r.read("home", Vec::new()).await }
        });
        let child = pid_in(dir.path().join("child")).await;
        let pid = pid_in(dir.path().join("pid")).await;
        let stopped = tokio::time::Instant::now();
        r.stop();
        assert_eq!(
            reading.await.unwrap().unwrap_err(),
            "使用量の上限を、時間内に読めませんでした。"
        );
        assert!(stopped.elapsed() < Duration::from_secs(1));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(alive(pid), "SIGTERM is ignored");
        until_gone(&[pid, child], KILL + Duration::from_secs(2)).await;
        // A read after the stop starts no Claude Code that would stay.
        std::fs::remove_file(dir.path().join("pid")).unwrap();
        assert_eq!(
            r.read("home", Vec::new()).await.unwrap_err(),
            "使用量の上限を、時間内に読めませんでした。"
        );
    }

    #[tokio::test]
    async fn asks_a_claude_code_once_for_those_that_come_together() {
        let dir = tempfile::tempdir().unwrap();
        let count = dir.path().join("count");
        let script = dir.path().join("claude");
        let line = answer(json!({"rate_limits": {"seven_day": {"utilization": 9}}}));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho x >> '{}'\nread a\nread b\nsleep 0.2\necho '{line}'\n",
                count.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let r = PlanUsageReader::new(script.to_string_lossy().into(), dir.path().join("_usage"));
        let (a, b) = tokio::join!(r.read("home", Vec::new()), r.read("home", Vec::new()));
        assert_eq!(a.unwrap().seven_day.map(|w| w.percent), Some(9.0));
        assert!(b.is_ok());
        // Kept for a while.
        r.read("home", Vec::new()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&count).unwrap(), "x\n");
        let missing = PlanUsageReader::new("/nonexistent/claude".into(), dir.path().join("_usage"));
        assert_eq!(
            missing.read("home", Vec::new()).await.unwrap_err(),
            "Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。"
        );
    }

    /// What Claude Code 2.1.325 answered to get_usage on a Claude.ai plan without a 5-hour limit (fields cut down).
    fn usage_answer() -> Value {
        json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "usage",
                "response": {
                    "session": {"total_cost_usd": 0, "model_usage": {}},
                    "subscription_type": "max",
                    "rate_limits_available": true,
                    "rate_limits": {
                        "five_hour": null,
                        "seven_day": {"utilization": 36, "resets_at": "2026-11-18T08:00:00.027769+00:00", "limit_dollars": null},
                        "seven_day_opus": null,
                        "seven_day_sonnet": null,
                        "tangelo": null,
                        "limits": [{"kind": "weekly_all", "group": "weekly", "percent": 36, "resets_at": "2026-11-18T08:00:00.027769+00:00"}],
                        "model_scoped": [{"display_name": "Fable", "utilization": 0, "resets_at": "2026-11-18T08:00:00+00:00"}],
                    },
                    "behaviors": null,
                },
            },
        })
    }

    /// What Claude Code printed: a message per line.
    fn out(messages: &[&Value]) -> String {
        messages.iter().map(|m| format!("{m}\n")).collect()
    }

    fn window(percent: f64, resets_at: Option<&str>) -> Option<PlanUsageWindow> {
        Some(PlanUsageWindow {
            percent,
            resets_at: resets_at.map(|r| Int(js::date_parse(r).unwrap())),
        })
    }

    // plan-usage.test.ts:53
    #[test]
    fn usage_of_keeps_a_limit_without_a_reset_time_and_the_sonnet_week_on_the_plans_usage_shows_it_for() {
        let mut a = usage_answer();
        let limits = &mut a["response"]["response"]["rate_limits"];
        limits["five_hour"] = json!({"utilization": 0, "resets_at": null});
        limits["seven_day_sonnet"] = json!({"utilization": 4, "resets_at": "2026-11-18T08:00:00Z"});
        let read = usage_of(&out(&[&a]), 1).unwrap();
        assert_eq!(read.five_hour, window(0.0, None));
        assert_eq!(read.seven_day_sonnet, window(4.0, Some("2026-11-18T08:00:00Z")));
        for plan in [json!("team"), Value::Null] {
            a["response"]["response"]["subscription_type"] = plan.clone();
            let sonnet = usage_of(&out(&[&a]), 1).unwrap().seven_day_sonnet;
            assert_eq!(sonnet.map(|w| w.percent), Some(4.0), "{plan}");
        }
        a["response"]["response"]["subscription_type"] = json!("pro");
        assert_eq!(usage_of(&out(&[&a]), 1).unwrap().seven_day_sonnet, None);
    }

    // plan-usage.test.ts:67
    #[test]
    fn usage_of_tells_an_account_without_a_claude_ai_plan_from_an_answer_it_cannot_read() {
        let mut api_key = usage_answer();
        api_key["response"]["response"]["rate_limits_available"] = json!(false);
        api_key["response"]["response"]["rate_limits"] = Value::Null;
        assert_eq!(
            usage_of(&out(&[&api_key]), 5),
            Ok(PlanUsage {
                at: Int(5),
                available: false,
                five_hour: None,
                seven_day: None,
                seven_day_sonnet: None,
                models: Vec::new(),
                account: None,
            })
        );

        let mut unread = api_key.clone();
        unread["response"]["response"]["rate_limits_available"] = json!(true);
        assert_eq!(
            usage_of(&out(&[&unread]), 5),
            Err("使用量の上限を読めませんでした（Claude.ai から使用量を読めませんでした）。".into())
        );

        let mut empty = usage_answer();
        empty["response"]["response"]["rate_limits"] = json!({
            "five_hour": null,
            "seven_day": null,
            "model_scoped": [{"display_name": "Fable", "utilization": null, "resets_at": null}],
        });
        assert_eq!(
            usage_of(&out(&[&empty]), 5),
            Err("使用量の上限を読めませんでした（答えに上限がありませんでした）。".into())
        );
    }

    // plan-usage.test.ts:82
    #[test]
    fn usage_of_passes_over_what_is_not_its_answer_and_says_when_there_is_none() {
        let init = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "init", "response": {"commands": [{"name": "usage"}]}}});
        let noise = "not json \"usage\"\n{\"type\":\"system\",\"subtype\":\"init\",\"usage\":1}\n";
        let read = usage_of(&format!("{noise}{}", out(&[&usage_answer()])), 1).unwrap();
        assert_eq!(read.seven_day.map(|w| w.percent), Some(36.0));
        assert_eq!(
            usage_of(&out(&[&init]), 1),
            Err("使用量の上限を読めませんでした（Claude Code が get_usage に答えませんでした）。".into())
        );
        let failed = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "usage", "error": "get_usage is not supported in this context"}});
        assert_eq!(
            usage_of(&out(&[&failed]), 1),
            Err("使用量の上限を読めませんでした（get_usage is not supported in this context）。".into())
        );
    }

    /// The reader's time in plan-usage.test.ts:175.
    static CLOCK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1_000_000);

    // plan-usage.test.ts:175
    #[tokio::test]
    async fn the_reader_starts_one_claude_code_for_asks_that_come_together_and_keeps_the_answer_for_a_while() {
        use std::sync::atomic::Ordering::SeqCst;
        let tmp = tempfile::tempdir().unwrap();
        let tmp = std::fs::canonicalize(tmp.path()).unwrap();
        // A stand-in for Claude Code that notes each run and the folder it runs in.
        let script = tmp.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$(pwd) ${{CLAUDE_CONFIG_DIR:-home}}\" >> '{}'\nread a\nread b\nsleep 0.1\necho '{}'\n",
                tmp.join("runs").display(),
                usage_answer()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let runs = || -> Vec<String> {
            std::fs::read_to_string(tmp.join("runs"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        };
        let dir = tmp.join("_usage");
        let mut reader = PlanUsageReader::new(script.to_string_lossy().into(), dir.clone());
        reader.now = || CLOCK.load(SeqCst);

        let home = || reader.read("home", Vec::new());
        let (a, b) = tokio::join!(home(), home());
        let a = a.unwrap();
        assert_eq!(b, Ok(a.clone()));
        assert_eq!(runs(), [format!("{} home", dir.display())]);
        assert_eq!(a.at, Int(1_000_000));
        assert_eq!(a.account.as_deref(), Some("home"));

        CLOCK.fetch_add(KEEP_MS - 1, SeqCst);
        assert_eq!(home().await, Ok(a.clone()));
        assert_eq!(runs().len(), 1);

        // Another account is read with its own CLAUDE_CONFIG_DIR, and kept apart: the one of home stays.
        let env = vec![("CLAUDE_CONFIG_DIR".to_string(), "/accounts/b".to_string())];
        let b = reader.read("b", env.clone()).await.unwrap();
        assert_eq!(b.account.as_deref(), Some("b"));
        assert_eq!(runs()[1], format!("{} /accounts/b", dir.display()));
        assert_eq!(home().await, Ok(a.clone()));
        assert_eq!(reader.read("b", env).await, Ok(b));
        assert_eq!(runs().len(), 2);

        CLOCK.fetch_add(2, SeqCst);
        let again = home().await.unwrap();
        assert_eq!(runs().len(), 3);
        assert_eq!(again.at, Int(1_000_000 + KEEP_MS + 1));
    }
}
