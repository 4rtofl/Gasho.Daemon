// The mock of Claude Code's CLI (`gasho-daemon mock-agent claude …`, mock_agents.rs). In a session's terminal it draws
// what gasho-daemon reads of Claude Code's screen (the banner, the prompt box, the permission dialog; screen.rs,
// dialogs.rs), and keeps what it reads in Claude Code's folder: sessions/<pid>.json and the transcript
// projects/<folder>/<session>.jsonl (sessions.rs, transcript.rs). It runs the hooks of its settings and the status
// line of --settings as Claude Code does, so the permission it asks for reaches Gasho through `hooks relay`. Its
// folder is the mocks' own (claude/): it reads and writes nothing of a real Claude Code. Also `claude --version`,
// `auth status`, `agents --json`, and the two `-p` that gasho-daemon runs.
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::scenario::{self, Agent, Step, Usage};
use crate::history::project_dir_name;
use crate::managed::random_uuid;
use crate::util::{iso_time, now_ms};

pub const VERSION: &str = "2.1.345";

/// Claude Code's folder for the mock: claude/ in the mocks' folder, always. CLAUDE_CONFIG_DIR is not followed: an
/// account's folder links to the real ~/.claude (docs/accounts.md), which the mock must not write into.
pub fn config_dir() -> Option<PathBuf> {
    super::mock_home().map(|h| h.join("claude"))
}

pub fn main(args: &[String]) -> i32 {
    let first = args.first().map(String::as_str);
    if matches!(first, Some("--version" | "-v")) {
        println!("{VERSION} (Claude Code)");
        return 0;
    }
    let Some(dir) = config_dir() else {
        eprintln!("the mock of claude has no folder (GASHO_MOCK_HOME)");
        return 1;
    };
    match first {
        Some("auth") => match args.get(1).map(String::as_str) {
            Some("status") => {
                println!(
                    "{}",
                    json!({ "loggedIn": true, "authMethod": "claude.ai", "subscriptionType": "max",
                            "email": "mock@example.invalid" })
                );
                0
            }
            _ => {
                println!("the mock of Claude Code is always logged in");
                0
            }
        },
        Some("agents") => {
            println!("{}", Value::Array(agents(&dir)));
            0
        }
        _ if args.iter().any(|a| a == "-p" || a == "--print") => print_mode(args),
        _ => match interactive(&dir, &Args::of(args)) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
    }
}

fn alive(pid: i64) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the process is there.
    pid > 0 && unsafe { libc::kill(pid as i32, 0) } == 0
}

/// `claude agents --json`: the sessions whose process runs.
pub fn agents(dir: &Path) -> Vec<Value> {
    let mut out: Vec<Value> = std::fs::read_dir(dir.join("sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            alive(v.get("pid")?.as_i64()?).then_some(v)
        })
        .map(|v| {
            let mut row = Map::new();
            for k in [
                "pid",
                "cwd",
                "kind",
                "startedAt",
                "sessionId",
                "name",
                "status",
                "waitingFor",
            ] {
                if let Some(x) = v.get(k).filter(|x| !x.is_null()) {
                    row.insert(k.into(), x.clone());
                }
            }
            let state = match v.get("status").and_then(Value::as_str) {
                Some("busy") => "working",
                Some("waiting") => "blocked",
                _ => "done",
            };
            row.insert("state".into(), state.into());
            Value::Object(row)
        })
        .collect();
    out.sort_by_key(|v| v.get("startedAt").and_then(Value::as_i64).unwrap_or(0));
    out
}

/// `claude -p …`: the plan's usage (stream-json control requests) or a turn's title.
fn print_mode(args: &[String]) -> i32 {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    if args.iter().any(|a| a == "stream-json") {
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("type").and_then(Value::as_str) != Some("control_request") {
                continue;
            }
            let id = v.get("request_id").cloned().unwrap_or(Value::Null);
            let response = match v.pointer("/request/subtype").and_then(Value::as_str) {
                Some("get_usage") => {
                    let at = |h: i64| iso_time(now_ms() + h * 3_600_000);
                    json!({ "subscription_type": "max", "rate_limits": {
                        "five_hour": { "utilization": 12, "resets_at": at(3) },
                        "seven_day": { "utilization": 40, "resets_at": at(72) },
                        "seven_day_sonnet": { "utilization": 8, "resets_at": at(72) },
                    }})
                }
                _ => json!({}),
            };
            let answer = json!({ "type": "control_response",
                                 "response": { "subtype": "success", "request_id": id, "response": response } });
            if writeln!(out, "{answer}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
        return 0;
    }
    let mut input = String::new();
    let _ = stdin.lock().read_to_string(&mut input);
    let result = json!({ "title": "モックのターン", "state": "done" }).to_string();
    println!(
        "{}",
        json!({ "type": "result", "subtype": "success", "is_error": false, "result": result })
    );
    0
}

/// What interactive Claude Code is started with, of what the mock uses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub resume: Option<String>,
    pub fork: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub settings: Option<Value>,
}

impl Args {
    pub fn of(args: &[String]) -> Args {
        let mut a = Args::default();
        let mut i = 0;
        while i < args.len() {
            let (flag, inline) = match args[i].split_once('=') {
                Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
                _ => (args[i].as_str(), None),
            };
            let mut value = || {
                inline.clone().or_else(|| {
                    i += 1;
                    args.get(i).cloned()
                })
            };
            match flag {
                "--resume" | "-r" => a.resume = value(),
                "--fork-session" => a.fork = true,
                "--model" => a.model = value(),
                "--effort" => a.effort = value(),
                "--settings" => a.settings = value().and_then(|s| serde_json::from_str(&s).ok()),
                _ => {}
            }
            i += 1;
        }
        a
    }
}

/// The model's id and its name, from what --model says.
pub fn model_of(arg: Option<&str>) -> (String, String) {
    let (id, name) = match arg.map(str::to_lowercase).as_deref() {
        Some("sonnet") => ("claude-sonnet-5-5", "Sonnet 5.5"),
        Some("haiku") => ("claude-haiku-5-5", "Haiku 5.5"),
        Some("fable") => ("claude-fable-5-2", "Fable 5.2"),
        Some(m) if m.starts_with("claude-") => return (m.to_string(), m.to_string()),
        _ => ("claude-opus-5-5", "Opus 5.5"),
    };
    (id.into(), name.into())
}

/// Writes a session's transcript, a record a line, each pointing to the one before it.
pub struct Transcript {
    pub file: PathBuf,
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    /// The effort Claude Code writes with each answer.
    pub effort: Option<String>,
    last: Option<String>,
}

impl Transcript {
    pub fn new(file: PathBuf, session_id: &str, cwd: &str, model: &str) -> Transcript {
        Transcript {
            file,
            session_id: session_id.into(),
            cwd: cwd.into(),
            model: model.into(),
            effort: None,
            last: None,
        }
    }

    fn write(&mut self, mut record: Map<String, Value>, at: i64) {
        let uuid = random_uuid();
        let mut line = Map::new();
        line.insert(
            "parentUuid".into(),
            self.last.clone().map_or(Value::Null, Value::String),
        );
        line.insert("isSidechain".into(), false.into());
        line.insert("userType".into(), "external".into());
        line.insert("cwd".into(), self.cwd.clone().into());
        line.insert("sessionId".into(), self.session_id.clone().into());
        line.insert("version".into(), VERSION.into());
        line.insert("gitBranch".into(), "".into());
        line.append(&mut record);
        line.insert("uuid".into(), uuid.clone().into());
        line.insert("timestamp".into(), iso_time(at).into());
        self.last = Some(uuid);
        if let Some(d) = self.file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.file) {
            let _ = writeln!(f, "{}", Value::Object(line));
        }
    }

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    pub fn user(&mut self, text: &str, at: i64) {
        let r = json!({ "type": "user", "message": { "role": "user", "content": text } });
        self.write(Self::obj(r), at);
    }

    pub fn assistant(&mut self, message_id: &str, content: Value, usage: &Usage, at: i64) {
        let mut r = json!({ "type": "assistant", "message": {
            "id": message_id, "type": "message", "role": "assistant", "model": self.model, "content": [content],
            "stop_reason": null, "usage": usage_json(usage),
        }});
        if let Some(e) = &self.effort {
            r["effort"] = e.clone().into();
        }
        self.write(Self::obj(r), at);
    }

    pub fn api_error(&mut self, message: &str, at: i64) {
        let r = json!({ "type": "assistant", "isApiErrorMessage": true, "message": {
            "id": format!("msg_mock_{}", &random_uuid()[..8]), "type": "message", "role": "assistant",
            "model": "<synthetic>", "content": [{ "type": "text", "text": format!("API Error: {message}") }],
            "usage": usage_json(&Usage::default()),
        }});
        self.write(Self::obj(r), at);
    }

    pub fn tool_result(&mut self, tool_id: &str, output: &str, error: bool, at: i64) {
        let r = json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": tool_id, "content": output, "is_error": error }] },
            "toolUseResult": if error { Value::String(format!("Error: {output}")) }
                             else { json!({ "stdout": output, "stderr": "", "interrupted": false, "isImage": false }) },
        });
        self.write(Self::obj(r), at);
    }

    pub fn title(&mut self, title: &str, at: i64) {
        // Claude Code writes these without the chain.
        let line = json!({ "type": "custom-title", "customTitle": title, "sessionId": self.session_id });
        if let Some(d) = self.file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.file) {
            let _ = writeln!(f, "{line}");
        }
        let _ = at;
    }

    pub fn cost(&mut self, usd: f64) {
        let line = json!({ "type": "cost-state", "totalCostUSD": usd, "sessionId": self.session_id });
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.file) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn usage_json(u: &Usage) -> Value {
    json!({
        "input_tokens": u.input, "output_tokens": u.output,
        "cache_read_input_tokens": u.cache_read, "cache_creation_input_tokens": u.cache_creation,
        "service_tier": "standard",
    })
}

/// What a turn costs, in dollars, as the mock counts it.
fn cost_of(u: &Usage) -> f64 {
    (u.input as f64 * 5.0 + u.output as f64 * 25.0 + u.cache_read as f64 * 0.5 + u.cache_creation as f64 * 6.25) / 1e6
}

/// The transcript of a session in `cwd`, in Claude Code's folder `dir`.
pub fn transcript_file(dir: &Path, cwd: &str, session_id: &str) -> PathBuf {
    dir.join("projects")
        .join(project_dir_name(cwd))
        .join(format!("{session_id}.jsonl"))
}

/// The transcript of `session_id` wherever it is in `dir`.
fn find_transcript(dir: &Path, session_id: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir.join("projects"))
        .ok()?
        .flatten()
        .map(|d| d.path().join(format!("{session_id}.jsonl")))
        .find(|f| f.is_file())
}

/// Writes the sample conversation into `dir` for `cwd` as `session_id`, in place of the one there, as if it ended an
/// hour ago.
pub fn write_sample(dir: &Path, cwd: &str, session_id: &str) -> Result<(), String> {
    let file = transcript_file(dir, cwd, session_id);
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let _ = std::fs::remove_file(&file);
    let (model, _) = model_of(None);
    let mut t = Transcript::new(file.clone(), session_id, cwd, &model);
    let c = scenario::sample_conversation(session_id, cwd, now_ms(), Agent::Claude);
    t.title(scenario::SAMPLE_TITLE, c.created_ms);
    let mut cost = 0.0;
    for turn in &c.turns {
        let mut at = turn.started_ms;
        t.user(&turn.prompt, at);
        let message_id = format!("msg_mock_{}", &random_uuid()[..8]);
        for e in &turn.events {
            at += 500;
            match e {
                scenario::Event::Text { text, .. } => {
                    t.assistant(&message_id, json!({ "type": "text", "text": text }), &turn.usage, at)
                }
                scenario::Event::Command {
                    id, command, output, ..
                } => {
                    let tool = format!("toolu_mock_{}", id.replace('-', "_"));
                    t.assistant(&message_id, bash_use(&tool, command), &turn.usage, at);
                    t.tool_result(&tool, output, false, at + 200);
                }
                scenario::Event::Tool {
                    id,
                    name,
                    input,
                    output,
                } => {
                    let tool = format!("toolu_mock_{}", id.replace('-', "_"));
                    t.assistant(&message_id, mcp_use(&tool, name, input), &turn.usage, at);
                    t.tool_result(&tool, output, false, at + 200);
                }
            }
        }
        if let Some(e) = &turn.error {
            t.api_error(e, at + 500);
        }
        cost += cost_of(&turn.usage);
    }
    t.cost(cost);
    // Its time is the conversation's, for the list of past conversations.
    let mtime = std::time::UNIX_EPOCH + Duration::from_millis(c.updated_ms as u64);
    if let Ok(f) = std::fs::File::options().write(true).open(&file) {
        let _ = f.set_modified(mtime);
    }
    Ok(())
}

/// The folder of the mock's commands of the scenarios, in Claude Code's folder `dir`: "/" lists mock/<id>.md as
/// /mock:<id> (skills.rs).
fn commands_dir(dir: &Path) -> PathBuf {
    dir.join("commands").join(scenario::PREFIX.trim_end_matches(':'))
}

/// Writes a command file for each scenario that Claude Code offers into Claude Code's folder `dir`, in place of those
/// there, so that "/" lists them with their descriptions.
pub fn write_commands(dir: &Path, scenarios: &scenario::Scenarios) -> Result<(), String> {
    let folder = commands_dir(dir);
    if folder.exists() {
        std::fs::remove_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for s in scenarios.offered(Agent::Claude) {
        let file = folder.join(format!("{}.md", s.id));
        let text = format!(
            "---\ndescription: {}\n---\nモックのシナリオ「{}」を動かします（gasho-daemon のモックのエージェント。起動のたびに書き直します）。\n",
            Value::String(s.listed()),
            s.name
        );
        std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(())
}

/// Whether a command typed after "/" is a turn of the mock: a scenario's (/mock:<id>), which runs as a message.
fn runs_a_scenario(name: &str) -> bool {
    name.starts_with(scenario::PREFIX)
}

/// The name Claude Code gives a tool of Gasho's MCP server: mcp__gasho__<tool>.
fn mcp_name(tool: &str) -> String {
    format!("mcp__{}__{tool}", crate::mcp::SERVER_NAME)
}

fn mcp_use(tool_id: &str, tool: &str, input: &Value) -> Value {
    json!({ "type": "tool_use", "id": tool_id, "name": mcp_name(tool), "input": input })
}

fn bash_use(tool_id: &str, command: &str) -> Value {
    json!({ "type": "tool_use", "id": tool_id, "name": "Bash",
            "input": { "command": command, "description": "モックのコマンド" } })
}

// ---- The hooks and the status line ----

/// The hooks of `event` that match `tool`, from Claude Code's settings and from --settings: their commands and
/// timeouts.
pub fn hooks_for(settings: &[Value], event: &str, tool: Option<&str>) -> Vec<(String, Duration)> {
    let mut out = Vec::new();
    for s in settings {
        let Some(groups) = s.pointer(&format!("/hooks/{event}")).and_then(Value::as_array) else {
            continue;
        };
        for g in groups {
            let matcher = g.get("matcher").and_then(Value::as_str).unwrap_or("");
            let matches = matcher.is_empty()
                || matcher == "*"
                || tool.is_some_and(|t| {
                    regex::Regex::new(&format!("^(?:{matcher})$"))
                        .map(|r| r.is_match(t))
                        .unwrap_or(false)
                });
            if !matches {
                continue;
            }
            for h in g.get("hooks").and_then(Value::as_array).into_iter().flatten() {
                if h.get("type").and_then(Value::as_str) != Some("command") {
                    continue;
                }
                let Some(command) = h.get("command").and_then(Value::as_str) else {
                    continue;
                };
                let timeout = h.get("timeout").and_then(Value::as_u64).unwrap_or(60);
                out.push((command.to_string(), Duration::from_secs(timeout)));
            }
        }
    }
    out
}

/// Runs `command` with `input` on its standard input, and gives what it printed; None when it failed or took longer
/// than `timeout`.
pub fn run_command(command: &str, input: &Value, timeout: Duration) -> Option<String> {
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", command])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut w) = child.stdin.take() {
        let _ = w.write_all(input.to_string().as_bytes());
    }
    let (tx, rx) = mpsc::channel();
    let mut out = child.stdout.take()?;
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    match rx.recv_timeout(timeout) {
        Ok(s) => {
            let ok = child.wait().map(|st| st.success()).unwrap_or(false);
            ok.then_some(s)
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

/// What a PermissionRequest hook decided: Some(true) allow, Some(false) deny (with whether to stop the turn), None
/// when it said nothing.
pub fn decision_of(output: &str) -> Option<(bool, bool)> {
    let v: Value = serde_json::from_str(output.trim()).ok()?;
    let d = v.pointer("/hookSpecificOutput/decision")?;
    match d.get("behavior").and_then(Value::as_str)? {
        "allow" => Some((true, false)),
        "deny" => Some((false, d.get("interrupt").and_then(Value::as_bool).unwrap_or(false))),
        _ => None,
    }
}

// ---- The terminal ----

/// How many columns a character takes in a terminal.
fn width_of(c: char) -> usize {
    let u = c as u32;
    let wide = matches!(u,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD);
    if wide { 2 } else { 1 }
}

/// `line` in lines of at most `width` columns.
fn wrap(line: &str, width: usize) -> Vec<String> {
    let width = width.max(4);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut w = 0;
    for c in line.chars() {
        let cw = width_of(c);
        if w + cw > width {
            out.push(std::mem::take(&mut cur));
            w = 0;
        }
        cur.push(c);
        w += cw;
    }
    out.push(cur);
    out
}

fn size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ fills `ws`.
    let ok = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) } == 0;
    if ok && ws.ws_col > 0 && ws.ws_row > 0 {
        (ws.ws_col as usize, ws.ws_row as usize)
    } else {
        (50, 50)
    }
}

/// The permission dialog the screen shows.
struct Dialog {
    command: String,
    selected: usize,
    answer: mpsc::Sender<Answer>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Allow,
    /// Refused; true stops the turn.
    Deny(bool),
}

const CHOICES: [&str; 3] = [
    "Yes",
    "Yes, and don't ask again for this command",
    "No, and tell Claude what to do differently (esc)",
];

/// What the screen shows.
struct Tui {
    banner: Vec<String>,
    lines: Vec<String>,
    input: String,
    busy: bool,
    dialog: Option<Dialog>,
}

impl Tui {
    /// The screen's lines, `w` columns by `h` rows; the placeholder is drawn dim.
    fn render(&self, w: usize, h: usize) -> Vec<String> {
        let rule = "─".repeat(w.saturating_sub(1).max(8));
        let mut bottom: Vec<String> = Vec::new();
        if let Some(d) = &self.dialog {
            let dashes = "╌".repeat(w.saturating_sub(1).max(8));
            bottom.push(rule.clone());
            bottom.push(" Bash command".into());
            bottom.push(dashes.clone());
            for l in wrap(&d.command, w.saturating_sub(4)) {
                bottom.push(format!("   {l}"));
            }
            bottom.push(dashes);
            bottom.push(" Do you want to proceed?".into());
            for (i, c) in CHOICES.iter().enumerate() {
                let mark = if i == d.selected { "❯" } else { " " };
                bottom.push(format!(" {mark} {}. {c}", i + 1));
            }
            bottom.push(String::new());
            bottom.push(" Esc to cancel".into());
        } else {
            // Claude Code shows "<effort> · /effort" there only for a while after a change, which the mock makes none.
            bottom.push(if self.busy {
                "✻ Working… (esc to interrupt)".into()
            } else {
                String::new()
            });
            bottom.push(rule.clone());
            let shown = if self.input.chars().count() > 400 || self.input.lines().count() > 4 {
                format!("[Pasted text #1 +{} lines]", self.input.lines().count())
            } else {
                self.input.clone()
            };
            if shown.is_empty() {
                bottom.push("❯ \x1b[2mTry \"このフォルダーを見て\"\x1b[22m".into());
            } else {
                let mut first = true;
                for l in shown.split('\n') {
                    for part in wrap(l, w.saturating_sub(3)) {
                        bottom.push(format!("{} {part}", if first { "❯" } else { " " }));
                        first = false;
                    }
                }
            }
            bottom.push(rule);
            bottom.push("  ? for shortcuts".into());
        }
        let mut top: Vec<String> = self.banner.clone();
        top.push(String::new());
        let mut convo: Vec<String> = Vec::new();
        for l in &self.lines {
            convo.extend(wrap(l, w.saturating_sub(1)));
        }
        let room = h.saturating_sub(bottom.len() + top.len());
        let skip = convo.len().saturating_sub(room);
        let mut screen = if skip > 0 {
            // A long conversation pushes the banner off the screen, as it scrolls away.
            let room = h.saturating_sub(bottom.len());
            convo[convo.len().saturating_sub(room)..].to_vec()
        } else {
            top.extend(convo);
            top
        };
        let pad = h.saturating_sub(screen.len() + bottom.len());
        screen.extend(std::iter::repeat_n(String::new(), pad));
        screen.extend(bottom);
        screen.truncate(h);
        screen
    }
}

struct Ui {
    tui: Mutex<Tui>,
}

impl Ui {
    fn draw(&self) {
        let tui = self.tui.lock().unwrap();
        let (w, h) = size();
        let mut s = String::from("\x1b[?25l");
        for (i, l) in tui.render(w, h).iter().enumerate() {
            s.push_str(&format!("\x1b[{};1H{l}\x1b[K", i + 1));
        }
        let mut out = std::io::stdout();
        let _ = out.write_all(s.as_bytes());
        let _ = out.flush();
    }

    fn with(&self, f: impl FnOnce(&mut Tui)) {
        f(&mut self.tui.lock().unwrap());
        self.draw();
    }

    fn say(&self, line: impl Into<String>) {
        let line = line.into();
        self.with(|t| t.lines.extend(line.split('\n').map(String::from)));
    }

    /// Writes `piece` at the end of the last line.
    fn add(&self, piece: &str) {
        self.with(|t| {
            let mut parts = piece.split('\n');
            if let Some(first) = parts.next() {
                match t.lines.last_mut() {
                    Some(l) => l.push_str(first),
                    None => t.lines.push(first.into()),
                }
            }
            t.lines.extend(parts.map(String::from));
        });
    }
}

/// A session's file in sessions/, which says its state.
struct Registry {
    file: PathBuf,
    base: Map<String, Value>,
}

impl Registry {
    fn set(&mut self, status: &str, waiting_for: Option<&str>) {
        self.base.insert("status".into(), status.into());
        match waiting_for {
            Some(w) => self.base.insert("waitingFor".into(), w.into()),
            None => self.base.remove("waitingFor"),
        };
        self.base.insert("statusUpdatedAt".into(), now_ms().into());
        let tmp = self.file.with_extension("json.tmp");
        let _ = std::fs::write(&tmp, Value::Object(self.base.clone()).to_string());
        let _ = std::fs::rename(&tmp, &self.file);
    }

    fn name(&mut self, name: &str) {
        self.base.insert("name".into(), name.into());
    }
}

static ENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    ENDING.store(true, Ordering::SeqCst);
}

struct Raw(Option<libc::termios>);

impl Raw {
    fn on() -> Raw {
        // SAFETY: tcgetattr and tcsetattr on the standard input, with a termios they fill.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return Raw(None);
            }
            let before = t;
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(0, libc::TCSANOW, &t);
            Raw(Some(before))
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(t) = self.0 {
            // SAFETY: as in on().
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, &t);
            }
        }
    }
}

/// A key, as gasho-daemon's terminal host sends them.
#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Text(String),
    Paste(String),
    Enter,
    Esc,
    Backspace,
    ClearLine,
    Up,
    Down,
    Other,
}

/// The keys in `bytes`, and what is left of them (a part of a key not yet read whole).
pub fn keys_of(bytes: &[u8]) -> (Vec<Key>, Vec<u8>) {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(b"\x1b[200~") {
            let Some(end) = find(rest, b"\x1b[201~") else {
                return (keys, rest.to_vec());
            };
            let text = String::from_utf8_lossy(&rest[6..end])
                .replace("\r\n", "\n")
                .replace('\r', "\n");
            keys.push(Key::Paste(text));
            i += end + 6;
            continue;
        }
        match rest[0] {
            0x1b => {
                let seq = |s: &[u8]| rest.starts_with(s);
                let (key, n) = if seq(b"\x1b[A") || seq(b"\x1bOA") {
                    (Key::Up, 3)
                } else if seq(b"\x1b[B") || seq(b"\x1bOB") {
                    (Key::Down, 3)
                } else if seq(b"\x1b[C") || seq(b"\x1b[D") || seq(b"\x1bOC") || seq(b"\x1bOD") {
                    (Key::Other, 3)
                } else if rest.len() >= 2 && rest[1] == b'[' {
                    // Another sequence: up to its final byte.
                    let end = rest[2..]
                        .iter()
                        .position(|b| (0x40..=0x7e).contains(b))
                        .map_or(rest.len(), |p| p + 3);
                    (Key::Other, end)
                } else {
                    (Key::Esc, 1)
                };
                keys.push(key);
                i += n;
            }
            b'\r' => {
                keys.push(Key::Enter);
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(Key::Backspace);
                i += 1;
            }
            0x15 | 0x03 => {
                keys.push(Key::ClearLine);
                i += 1;
            }
            b'\n' => {
                keys.push(Key::Text("\n".into()));
                i += 1;
            }
            b if b < 0x20 => {
                keys.push(Key::Other);
                i += 1;
            }
            _ => {
                // A character: as many bytes as UTF-8 gives it.
                let n = match rest[0] {
                    b if b >= 0xf0 => 4,
                    b if b >= 0xe0 => 3,
                    b if b >= 0xc0 => 2,
                    _ => 1,
                };
                if rest.len() < n {
                    return (keys, rest.to_vec());
                }
                let s = String::from_utf8_lossy(&rest[..n]).into_owned();
                match keys.last_mut() {
                    Some(Key::Text(t)) => t.push_str(&s),
                    _ => keys.push(Key::Text(s)),
                }
                i += n;
            }
        }
    }
    (keys, Vec::new())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// What a session shares between the keys and the turns.
struct Session {
    ui: Arc<Ui>,
    registry: Mutex<Registry>,
    transcript: Mutex<Transcript>,
    settings: Vec<Value>,
    status_line: Option<String>,
    session_id: String,
    cwd: String,
    model_name: String,
    cancel: AtomicBool,
    turns: Mutex<usize>,
    cost: Mutex<f64>,
    tokens: Mutex<Usage>,
}

impl Session {
    fn hook_input(&self, event: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("session_id".into(), self.session_id.clone().into());
        m.insert(
            "transcript_path".into(),
            self.transcript
                .lock()
                .unwrap()
                .file
                .to_string_lossy()
                .into_owned()
                .into(),
        );
        m.insert("cwd".into(), self.cwd.clone().into());
        m.insert("permission_mode".into(), "default".into());
        m.insert("hook_event_name".into(), event.into());
        m
    }

    /// Runs the hooks of `event` one after another, and gives what each printed.
    fn hook(&self, event: &str, tool: Option<&str>, more: Value) -> Vec<String> {
        let mut input = self.hook_input(event);
        if let Value::Object(m) = more {
            input.extend(m);
        }
        let input = Value::Object(input);
        hooks_for(&self.settings, event, tool)
            .into_iter()
            .filter_map(|(command, timeout)| run_command(&command, &input, timeout))
            .collect()
    }

    fn status(&self, status: &str, waiting_for: Option<&str>) {
        self.registry.lock().unwrap().set(status, waiting_for);
    }

    /// Runs the status line of --settings, as Claude Code does after a turn.
    fn report_status(&self) {
        let Some(command) = &self.status_line else { return };
        let tokens = *self.tokens.lock().unwrap();
        let now_s = now_ms() / 1000;
        let input = json!({
            "session_id": self.session_id, "cwd": self.cwd, "version": VERSION,
            "model": { "id": self.transcript.lock().unwrap().model, "display_name": self.model_name },
            "workspace": { "current_dir": self.cwd },
            "cost": { "total_cost_usd": *self.cost.lock().unwrap() },
            "context_window": {
                "context_window_size": scenario::CONTEXT_WINDOW,
                "current_usage": { "input_tokens": tokens.input, "output_tokens": tokens.output,
                                   "cache_creation_input_tokens": tokens.cache_creation,
                                   "cache_read_input_tokens": tokens.cache_read },
            },
            "rate_limits": {
                "five_hour": { "used_percentage": 12, "resets_at": now_s + 3 * 3600 },
                "seven_day": { "used_percentage": 40, "resets_at": now_s + 3 * 86400 },
            },
        });
        let _ = run_command(command, &input, Duration::from_secs(10));
    }

    fn run_turn(self: &Arc<Self>, prompt: &str) {
        self.cancel.store(false, Ordering::SeqCst);
        self.status("busy", None);
        self.ui.with(|t| t.busy = true);
        let n = {
            let mut turns = self.turns.lock().unwrap();
            *turns += 1;
            *turns - 1
        };
        let (steps, usage) = scenario::reply_to(prompt, None, n, Agent::Claude);
        self.transcript.lock().unwrap().user(prompt, now_ms());
        self.ui.say(format!("\n> {}", prompt.replace('\n', "\n  ")));
        self.hook("UserPromptSubmit", None, json!({ "prompt": prompt }));
        let message_id = format!("msg_mock_{}", &random_uuid()[..12]);
        let pace = scenario::pace();
        let mut last_text = String::new();
        let mut ended = Ended::Done;
        for step in steps {
            std::thread::sleep(pace);
            if self.cancel.load(Ordering::SeqCst) {
                ended = Ended::Interrupted;
                break;
            }
            match step {
                Step::Text(text) => {
                    self.ui.say("⏺ ");
                    for piece in scenario::pieces(&text) {
                        self.ui.add(&piece);
                        std::thread::sleep(pace / 3);
                    }
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "text", "text": text }),
                        &usage,
                        now_ms(),
                    );
                    last_text = text;
                }
                Step::Command { command, output, ask } => {
                    let tool_id = format!("toolu_mock_{}", &random_uuid()[..12].replace('-', ""));
                    let input = json!({ "command": command, "description": "モックのコマンド" });
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        bash_use(&tool_id, &command),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ Bash({command})"));
                    let call = json!({ "tool_name": "Bash", "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some("Bash"), call.clone());
                    if ask {
                        match self.ask(&command, &call) {
                            Answer::Allow => {}
                            Answer::Deny(stop) => {
                                let said =
                                    "The user doesn't want to proceed with this tool use. The tool use was rejected.";
                                self.transcript
                                    .lock()
                                    .unwrap()
                                    .tool_result(&tool_id, said, true, now_ms());
                                self.ui.say("  ⎿  拒否されました");
                                if stop {
                                    ended = Ended::Refused;
                                    break;
                                }
                                std::thread::sleep(pace);
                                self.ui.say(format!("⏺ {}", scenario::DECLINED_TEXT));
                                self.transcript.lock().unwrap().assistant(
                                    &message_id,
                                    json!({ "type": "text", "text": scenario::DECLINED_TEXT }),
                                    &usage,
                                    now_ms(),
                                );
                                last_text = scenario::DECLINED_TEXT.into();
                                break;
                            }
                        }
                    }
                    if self.cancel.load(Ordering::SeqCst) {
                        ended = Ended::Interrupted;
                        break;
                    }
                    self.transcript
                        .lock()
                        .unwrap()
                        .tool_result(&tool_id, &output, false, now_ms());
                    let first = output.lines().next().unwrap_or("(No content)");
                    self.ui.say(format!("  ⎿  {first}"));
                    self.hook(
                        "PostToolUse",
                        Some("Bash"),
                        json!({ "tool_name": "Bash", "tool_input": input, "tool_use_id": tool_id,
                                "tool_response": { "stdout": output, "stderr": "", "interrupted": false } }),
                    );
                }
                Step::Tool { name, input, output } => {
                    let tool_id = format!("toolu_mock_{}", &random_uuid()[..12].replace('-', ""));
                    let tool_name = mcp_name(&name);
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        mcp_use(&tool_id, &name, &input),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ gasho - {name} (MCP)"));
                    let call = json!({ "tool_name": tool_name, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(&tool_name), call);
                    self.transcript
                        .lock()
                        .unwrap()
                        .tool_result(&tool_id, &output, false, now_ms());
                    self.ui.say(format!("  ⎿  {output}"));
                    self.hook(
                        "PostToolUse",
                        Some(&tool_name),
                        json!({ "tool_name": tool_name, "tool_input": input, "tool_use_id": tool_id,
                                "tool_response": [{ "type": "text", "text": output }] }),
                    );
                }
                Step::Fail(m) => {
                    self.transcript.lock().unwrap().api_error(&m, now_ms());
                    self.ui.say(format!("⎿  API Error: {m}"));
                    ended = Ended::Failed(m);
                    break;
                }
            }
        }
        {
            let mut tokens = self.tokens.lock().unwrap();
            *tokens = usage;
            let mut cost = self.cost.lock().unwrap();
            *cost += cost_of(&usage);
            self.transcript.lock().unwrap().cost(*cost);
        }
        match ended {
            Ended::Done => {
                self.hook(
                    "Stop",
                    None,
                    json!({ "stop_hook_active": false, "last_assistant_message": last_text }),
                );
            }
            Ended::Failed(m) => {
                self.hook("StopFailure", None, json!({ "error": m }));
            }
            Ended::Interrupted | Ended::Refused => {
                let said = if matches!(ended, Ended::Refused) {
                    "[Request interrupted by user for tool use]"
                } else {
                    "[Request interrupted by user]"
                };
                self.transcript.lock().unwrap().user(said, now_ms());
                self.ui.say("  ⎿  Interrupted · What should Claude do instead?");
            }
        }
        self.report_status();
        self.ui.with(|t| t.busy = false);
        self.status("idle", None);
    }

    /// Asks whether to run `command`: the dialog on the screen and the PermissionRequest hooks, whichever answers
    /// first. A hook that says nothing leaves the dialog to the keys.
    fn ask(self: &Arc<Self>, command: &str, call: &Value) -> Answer {
        let (tx, rx) = mpsc::channel();
        self.status("waiting", Some("permission prompt"));
        self.ui.with(|t| {
            t.dialog = Some(Dialog {
                command: command.into(),
                selected: 0,
                answer: tx.clone(),
            })
        });
        {
            let (me, call, tx) = (self.clone(), call.clone(), tx.clone());
            std::thread::spawn(move || {
                let mut more = call;
                more["permission_suggestions"] = json!([{
                    "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "touch:*" }],
                    "behavior": "allow", "destination": "localSettings",
                }]);
                for out in me.hook("PermissionRequest", Some("Bash"), more) {
                    if let Some((allow, stop)) = decision_of(&out) {
                        let _ = tx.send(if allow { Answer::Allow } else { Answer::Deny(stop) });
                        return;
                    }
                }
            });
        }
        drop(tx);
        let answer = loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(a) => break a,
                Err(RecvTimeoutError::Timeout) if self.cancel.load(Ordering::SeqCst) => break Answer::Deny(true),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break Answer::Deny(true),
            }
        };
        self.ui.with(|t| t.dialog = None);
        self.status("busy", None);
        answer
    }
}

enum Ended {
    Done,
    Failed(String),
    Interrupted,
    Refused,
}

fn interactive(dir: &Path, args: &Args) -> Result<(), String> {
    let cwd = std::env::current_dir()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".into());
    let (model, model_name) = model_of(args.model.as_deref());
    let mut lines: Vec<String> = Vec::new();
    let (session_id, file) = match &args.resume {
        Some(id) => {
            let from =
                find_transcript(dir, id).ok_or_else(|| format!("No conversation found with session ID: {id}"))?;
            lines = shown_lines(&from);
            if args.fork {
                let new = random_uuid();
                let file = transcript_file(dir, &cwd, &new);
                if let Some(d) = file.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                std::fs::copy(&from, &file).map_err(|e| e.to_string())?;
                (new, file)
            } else {
                (id.clone(), from)
            }
        }
        None => {
            let id = random_uuid();
            (id.clone(), transcript_file(dir, &cwd, &id))
        }
    };
    let pid = std::process::id();
    let sessions = dir.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| format!("{}: {e}", sessions.display()))?;
    let mut base = Map::new();
    base.insert("pid".into(), pid.into());
    base.insert("sessionId".into(), session_id.clone().into());
    base.insert("cwd".into(), cwd.clone().into());
    base.insert("startedAt".into(), now_ms().into());
    base.insert("kind".into(), "interactive".into());
    base.insert("entrypoint".into(), "cli".into());
    base.insert("version".into(), VERSION.into());
    let mut registry = Registry {
        file: sessions.join(format!("{pid}.json")),
        base,
    };
    let mut settings = Vec::new();
    if let Ok(text) = std::fs::read_to_string(dir.join("settings.json"))
        && let Ok(v) = serde_json::from_str::<Value>(&text)
    {
        settings.push(v);
    }
    let status_line = args
        .settings
        .as_ref()
        .and_then(|s| s.pointer("/statusLine/command"))
        .and_then(Value::as_str)
        .map(String::from);
    settings.extend(args.settings.clone());
    let turns = lines.iter().filter(|l| l.starts_with('>')).count();
    let banner = vec![
        format!(" ▐▛███▜▌   Claude Code v{VERSION}"),
        format!("▝▜█████▛▘  {model_name} · Claude Max"),
        format!("  ▘▘ ▝▝    {}", scenario::clip(&cwd, 36)),
        "           (mock: AI is not called)".into(),
    ];
    let ui = Arc::new(Ui {
        tui: Mutex::new(Tui {
            banner,
            lines,
            input: String::new(),
            busy: false,
            dialog: None,
        }),
    });
    let _raw = Raw::on();
    // SAFETY: the handlers only set an atomic flag.
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }
    // Bracketed paste, the whole screen.
    print!("\x1b[?2004h\x1b[2J");
    ui.draw();
    registry.set("idle", None);
    let session = Arc::new(Session {
        ui: ui.clone(),
        registry: Mutex::new(registry),
        transcript: Mutex::new(Transcript {
            effort: Some(args.effort.clone().unwrap_or_else(|| "high".into())),
            ..Transcript::new(file, &session_id, &cwd, &model)
        }),
        settings,
        status_line,
        session_id,
        cwd,
        model_name,
        cancel: AtomicBool::new(false),
        turns: Mutex::new(turns),
        cost: Mutex::new(0.0),
        tokens: Mutex::new(Usage::default()),
    });
    session.report_status();

    // The turns, one after another.
    let queue: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let (work_tx, work_rx) = mpsc::channel::<()>();
    {
        let (session, queue) = (session.clone(), queue.clone());
        std::thread::spawn(move || {
            while work_rx.recv().is_ok() {
                loop {
                    let next = queue.lock().unwrap().pop_front();
                    let Some(prompt) = next else { break };
                    session.run_turn(&prompt);
                }
            }
        });
    }
    // The keys.
    let (key_tx, key_rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut stdin = std::io::stdin();
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if key_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut pending: Vec<u8> = Vec::new();
    let mut ticks = 0u32;
    while !ENDING.load(Ordering::SeqCst) {
        let bytes = match key_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(b) => b,
            Err(RecvTimeoutError::Timeout) => {
                ticks += 1;
                // Now and then, for a terminal that was resized.
                if ticks.is_multiple_of(20) {
                    ui.draw();
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        pending.extend(bytes);
        let (keys, rest) = keys_of(&pending);
        pending = rest;
        for key in keys {
            if on_key(&session, &queue, &work_tx, key) {
                ENDING.store(true, Ordering::SeqCst);
            }
        }
    }
    let file = session.registry.lock().unwrap().file.clone();
    let _ = std::fs::remove_file(file);
    print!("\x1b[?2004l\x1b[?25h\r\n");
    let _ = std::io::stdout().flush();
    Ok(())
}

/// Handles a key; true to end.
fn on_key(session: &Arc<Session>, queue: &Mutex<VecDeque<String>>, work: &mpsc::Sender<()>, key: Key) -> bool {
    let ui = &session.ui;
    let mut tui = ui.tui.lock().unwrap();
    if let Some(d) = &mut tui.dialog {
        let answer = match key {
            Key::Up => {
                d.selected = d.selected.saturating_sub(1);
                None
            }
            Key::Down => {
                d.selected = (d.selected + 1).min(CHOICES.len() - 1);
                None
            }
            Key::Enter => Some(if d.selected < 2 {
                Answer::Allow
            } else {
                Answer::Deny(true)
            }),
            Key::Esc => Some(Answer::Deny(true)),
            Key::Text(t) if t == "1" || t == "2" => Some(Answer::Allow),
            Key::Text(t) if t == "3" => Some(Answer::Deny(true)),
            _ => None,
        };
        if let Some(a) = answer {
            let _ = d.answer.send(a);
        }
        drop(tui);
        ui.draw();
        return false;
    }
    match key {
        Key::Text(t) | Key::Paste(t) => tui.input.push_str(&t),
        Key::Backspace => {
            tui.input.pop();
        }
        Key::ClearLine => tui.input.clear(),
        Key::Esc => {
            if tui.busy {
                session.cancel.store(true, Ordering::SeqCst);
            }
        }
        Key::Enter => {
            let text = std::mem::take(&mut tui.input);
            let text = text.trim().to_string();
            drop(tui);
            ui.draw();
            return submit(session, queue, work, &text);
        }
        _ => {}
    }
    drop(tui);
    ui.draw();
    false
}

/// What Enter does with the text in the box; true to end.
fn submit(session: &Arc<Session>, queue: &Mutex<VecDeque<String>>, work: &mpsc::Sender<()>, text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if let Some(command) = text.strip_prefix('/') {
        let (name, arg) = command.split_once(char::is_whitespace).unwrap_or((command, ""));
        match name {
            _ if runs_a_scenario(name) => {
                queue.lock().unwrap().push_back(text.to_string());
                let _ = work.send(());
            }
            "exit" | "quit" => return true,
            "rename" | "name" if !arg.trim().is_empty() => {
                let title = arg.trim();
                session.transcript.lock().unwrap().title(title, now_ms());
                let mut r = session.registry.lock().unwrap();
                r.name(title);
                let status = r
                    .base
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("idle")
                    .to_string();
                r.set(&status, None);
                drop(r);
                session.ui.say(format!("  ⎿  Session renamed to: {title}"));
            }
            _ => session.ui.say(format!(
                "  ⎿  /{name} はモックでは使えません（AI を呼ばないモックです）"
            )),
        }
        return false;
    }
    queue.lock().unwrap().push_back(text.to_string());
    let _ = work.send(());
    false
}

/// What the screen shows of a conversation opened again: what was said, in short.
fn shown_lines(file: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let text = std::fs::read_to_string(file).unwrap_or_default();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let content = v.pointer("/message/content");
        match v.get("type").and_then(Value::as_str) {
            Some("user") => {
                if let Some(t) = content.and_then(Value::as_str) {
                    out.push(String::new());
                    out.push(format!("> {}", scenario::clip(t, 200)));
                }
            }
            Some("assistant") => {
                for b in content.and_then(Value::as_array).into_iter().flatten() {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let t = b.get("text").and_then(Value::as_str).unwrap_or("");
                            out.extend(format!("⏺ {t}").split('\n').map(String::from));
                        }
                        Some("tool_use") => {
                            let c = b.pointer("/input/command").and_then(Value::as_str).unwrap_or("");
                            out.push(format!("⏺ Bash({c})"));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{
        Screen, at_bottom, banner_model, prompt_box_lines, prompt_holds, read_screen, status_line, typed_in_box,
    };

    /// The screen as gasho-daemon reads it from the terminal host's dump.
    fn screen_of(tui: &Tui) -> Screen {
        read_screen(&tui.render(50, 50).join("\n"))
    }

    fn tui() -> Tui {
        Tui {
            banner: vec![
                format!(" ▐▛███▜▌   Claude Code v{VERSION}"),
                "▝▜█████▛▘  Opus 5.5 · Claude Max".into(),
                "  ▘▘ ▝▝    /w".into(),
            ],
            lines: Vec::new(),
            input: String::new(),
            busy: false,
            dialog: None,
        }
    }

    #[test]
    fn the_screen_is_read_as_claude_codes_an_empty_box_and_a_model() {
        let t = tui();
        let screen = screen_of(&t);
        let s = &screen.plain;
        assert_eq!(s.lines().count(), 50);
        assert!(prompt_box_lines(s).is_some());
        assert_eq!(typed_in_box(&screen).as_deref(), Some(""));
        assert_eq!(banner_model(s).as_deref(), Some("Opus 5.5"));
        assert_eq!(status_line(s), None);
    }

    #[test]
    fn the_box_is_read_under_the_figures_whatever_part_of_their_json_is_on_the_screen() {
        let (steps, _) = scenario::reply_to("図を見せて", None, 0, Agent::Claude);
        let [Step::Text(text)] = &steps[..] else {
            panic!("{steps:?}")
        };
        let mut t = tui();
        t.busy = true;
        let mut written = String::from("⏺ ");
        for piece in scenario::pieces(text) {
            written.push_str(&piece);
            t.lines = written.split('\n').map(String::from).collect();
            let screen = screen_of(&t);
            assert_eq!(screen.plain.lines().count(), 50);
            assert!(
                screen
                    .plain
                    .lines()
                    .all(|l| l.chars().map(width_of).sum::<usize>() <= 50)
            );
            assert!(prompt_box_lines(&screen.plain).is_some());
            assert_eq!(typed_in_box(&screen).as_deref(), Some(""));
            assert!(crate::dialogs::permission_dialog(&screen.plain).is_none());
            t.input = "次の文".into();
            assert!(prompt_holds(&screen_of(&t), "次の文"));
            t.input.clear();
        }
    }

    #[test]
    fn what_is_typed_shows_in_the_box_and_a_long_paste_as_pasted_text() {
        let mut t = tui();
        t.input = "こんにちは、モックのエージェント".into();
        assert!(prompt_holds(&screen_of(&t), "こんにちは、モックのエージェント"));
        t.input = "x\n".repeat(10);
        assert!(prompt_holds(&screen_of(&t), &"x\n".repeat(10)));
    }

    #[test]
    fn the_permission_dialog_is_read_as_claude_codes_with_the_command_between_its_dashes() {
        let mut t = tui();
        let (tx, _rx) = mpsc::channel();
        t.dialog = Some(Dialog {
            command: scenario::testing::asked_command(),
            selected: 0,
            answer: tx,
        });
        let s = screen_of(&t).plain;
        let options = crate::dialogs::permission_dialog(&s).unwrap();
        assert_eq!(options.len(), 3);
        assert!(options[0].selected);
        let text = crate::dialogs::permission_dialog_text(&s).unwrap();
        assert!(text.top);
        assert_eq!(text.lines[0].trim(), "Bash command");
        assert!(
            text.lines
                .iter()
                .any(|l| l.trim() == scenario::testing::asked_command())
        );
        assert!(at_bottom(&s, crate::screen::permission_prompt_re(), 15));
    }

    #[test]
    fn keys_are_read_as_the_terminal_host_sends_them() {
        let (keys, rest) = keys_of("あ\x1b[200~a\rb\x1b[201~\r\x1b\x1b[A\x7f\x15".as_bytes());
        assert_eq!(
            keys,
            vec![
                Key::Text("あ".into()),
                Key::Paste("a\nb".into()),
                Key::Enter,
                Key::Esc,
                Key::Up,
                Key::Backspace,
                Key::ClearLine
            ]
        );
        assert!(rest.is_empty());
        let (keys, rest) = keys_of(b"\x1b[200~half");
        assert!(keys.is_empty());
        assert_eq!(rest, b"\x1b[200~half");
    }

    #[test]
    fn args_are_read_with_or_without_an_equals_sign() {
        let a = Args::of(&[
            "--remote-control=x".into(),
            "--resume".into(),
            "abc".into(),
            "--fork-session".into(),
            "--model=sonnet".into(),
            "--settings".into(),
            r#"{"statusLine":{"command":"s"}}"#.into(),
        ]);
        assert_eq!(a.resume.as_deref(), Some("abc"));
        assert!(a.fork);
        assert_eq!(a.model.as_deref(), Some("sonnet"));
        assert_eq!(a.settings.unwrap()["statusLine"]["command"], "s");
        assert_eq!(model_of(Some("sonnet")).0, "claude-sonnet-5-5");
    }

    #[test]
    fn hooks_are_found_by_event_and_matcher_and_a_decision_is_read_from_what_they_print() {
        let settings = vec![
            json!({ "hooks": { "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "a", "timeout": 3600 }] }] } }),
            json!({ "hooks": { "PermissionRequest": [{ "matcher": "AskUserQuestion", "hooks": [{ "type": "command", "command": "b" }] }] } }),
        ];
        let found = hooks_for(&settings, "PermissionRequest", Some("Bash"));
        assert_eq!(found, vec![("a".to_string(), Duration::from_secs(3600))]);
        assert_eq!(
            hooks_for(&settings, "PermissionRequest", Some("AskUserQuestion")).len(),
            2
        );
        assert_eq!(
            decision_of(
                r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#
            ),
            Some((true, false))
        );
        assert_eq!(
            decision_of(r#"{"hookSpecificOutput":{"decision":{"behavior":"deny","interrupt":true}}}"#),
            Some((false, true))
        );
        assert_eq!(decision_of(""), None);
        assert_eq!(
            run_command("cat", &json!({ "a": 1 }), Duration::from_secs(5)).as_deref(),
            Some(r#"{"a":1}"#)
        );
    }

    #[tokio::test]
    async fn the_sample_transcript_is_read_by_gasho_as_a_past_conversation_with_its_turns() {
        let dir = tempfile::tempdir().unwrap();
        write_sample(dir.path(), "/w", "00000000-0000-4000-8000-00000000c1a0").unwrap();
        // Written again, it is the same one: not a second.
        write_sample(dir.path(), "/w", "00000000-0000-4000-8000-00000000c1a0").unwrap();
        let past = crate::history::past_conversations(dir.path(), "/w", false, &Default::default(), 10).await;
        assert_eq!(past.len(), 1);
        assert_eq!(past[0].title.as_deref(), Some(scenario::SAMPLE_TITLE));
        let file = transcript_file(dir.path(), "/w", "00000000-0000-4000-8000-00000000c1a0");
        let text = std::fs::read_to_string(&file).unwrap();
        // ls and touch, then the steps' two commands and their four set_steps.
        assert_eq!(text.matches(r#""type":"tool_use""#).count(), 8);
        assert_eq!(text.matches(r#""name":"mcp__gasho__set_steps""#).count(), 4);
        assert!(text.contains("isApiErrorMessage"));
        assert!(text.contains(r#""cache_read_input_tokens""#));
    }

    // The script of the steps: set_steps as Claude Code names a tool of Gasho's MCP server.
    #[test]
    fn set_steps_is_named_as_claude_code_names_a_tool_of_gashos_mcp_server() {
        let input = scenario::testing::set_steps_input(0);
        assert_eq!(
            mcp_use("toolu_1", "set_steps", &input),
            json!({ "type": "tool_use", "id": "toolu_1", "name": "mcp__gasho__set_steps", "input": input })
        );
    }

    // "/" lists the scenarios that Claude Code offers, as gasho-daemon reads the commands of Claude Code's folder, with
    // their names and descriptions; what it puts in the box for one, typed, runs that scenario. A file added to the
    // scenarios is listed too, and runs.
    #[tokio::test]
    async fn the_slash_lists_the_scenarios_of_claude_code_and_one_typed_from_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        let cwd = dir.path().join("w");
        std::fs::create_dir_all(&cwd).unwrap();
        // One left from before, of a scenario that is no more.
        std::fs::create_dir_all(commands_dir(&claude)).unwrap();
        std::fs::write(commands_dir(&claude).join("gone.md"), "Gone\n").unwrap();
        let scenarios = scenario::testing::with(&[scenario::testing::ADDED]);
        write_commands(&claude, &scenarios).unwrap();
        let listed = crate::skills::list_skills(&crate::skills::SkillPlaces {
            claude_dir: claude.clone(),
            claude_json: dir.path().join(".claude.json"),
            cwd,
            worktree: None,
            plugin_dirs: Vec::new(),
        })
        .await;
        let mut want: Vec<(String, Option<String>)> = scenarios
            .offered(Agent::Claude)
            .map(|s| (s.command(), Some(s.listed())))
            .collect();
        want.sort();
        let got: Vec<(String, Option<String>)> = listed.into_iter().map(|s| (s.name, s.description)).collect();
        assert_eq!(got, want);
        assert!(
            got.iter()
                .any(|(n, d)| n == "mock:ask" && d.as_deref() == Some("許可：コマンドの実行の許可を求める"))
        );
        assert!(got.iter().any(|(n, _)| n == "mock:hello"));
        for (name, _) in &got {
            // What the box has once it is chosen (Gasho.Web's prompt-input.tsx), as Enter takes it.
            let typed = format!("/{name} ");
            let typed = typed.trim();
            let command = typed.strip_prefix('/').unwrap();
            assert!(runs_a_scenario(command), "{typed}");
            assert_eq!(scenarios.choose(typed, None, Agent::Claude).command(), *name);
        }
        assert!(!runs_a_scenario("rename"));
        // Written again with the scenarios as they are, the added one is gone.
        write_commands(&claude, scenario::all()).unwrap();
        let mut files: Vec<String> = std::fs::read_dir(commands_dir(&claude))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(
            files,
            ["ask.md", "error.md", "figures.md", "long.md", "plain.md", "steps.md"]
        );
    }
}
