// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mock of Claude Code's CLI (`gasho-daemon mock-agent claude …`, mock_agents.rs). In a session's terminal it draws
// what gasho-daemon reads of Claude Code's screen (the banner, the prompt box, the permission mode under it, the
// permission dialog; screen.rs, dialogs.rs), and keeps what it reads in Claude Code's folder: sessions/<pid>.json and the transcript
// projects/<folder>/<session>.jsonl (sessions.rs, transcript.rs). It runs the hooks of its settings and the status
// line of --settings as Claude Code does, so the permission it asks for reaches Gasho through `hooks relay`. Its
// folder is the mocks' own (claude/): it reads and writes nothing of a real Claude Code. Also `claude --version`,
// `auth status`, `auth login` and `auth logout` for the account of CLAUDE_CONFIG_DIR (login.rs), `agents --json`, and
// the `-p` that gasho-daemon runs.
use std::collections::VecDeque;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_os::process;
use serde_json::{Map, Value, json};

use super::limits;
use super::login::{self, Account, Cli};
use super::scenario::{self, Agent, Step, Usage};
use crate::history::project_dir_name;
use crate::managed::random_uuid;
use crate::model_catalog::ALIASES;
use crate::reply_html::tools::HTML_SHOW;
use crate::util::{iso_time, now_ms};

pub const VERSION: &str = "2.1.345";

/// Claude Code's folder for the mock: claude/ in the mocks' folder, always. CLAUDE_CONFIG_DIR is followed only for the
/// login (login.rs): the account's folder links to this one's entries, and its sessions are kept here as "home"'s.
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
        Some("auth") => auth(args.get(1).map(String::as_str)),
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

/// `claude auth status|login|logout`, for the account of CLAUDE_CONFIG_DIR.
fn auth(what: Option<&str>) -> i32 {
    let Some(account) = Account::current(Cli::Claude) else {
        eprintln!("the mock of claude has no folder (GASHO_MOCK_HOME)");
        return 1;
    };
    match what {
        Some("status") => {
            let (said, code) = auth_status(&account);
            println!("{said}");
            code
        }
        Some("login") => auth_login(&account, &mut std::io::stdin().lock(), &mut std::io::stdout()),
        Some("logout") => match account.log_out() {
            Ok(()) => {
                println!("Successfully logged out from your Anthropic account.");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        _ => {
            eprintln!("the mock of claude does not know this auth command");
            2
        }
    }
}

/// `claude auth status --json`, with its exit code: 1 when not logged in.
fn auth_status(account: &Account) -> (Value, i32) {
    match account.identity() {
        Some(me) => (
            json!({ "loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty",
                    "email": me.email, "subscriptionType": me.plan }),
            0,
        ),
        None => (
            json!({ "loggedIn": false, "authMethod": "none", "apiProvider": "firstParty" }),
            1,
        ),
    }
}

/// `claude auth login` on its terminal, as Claude Code's: the URL to open, then the code its page shows, asked again
/// while it is wrong (shorter than a page's).
fn auth_login(account: &Account, input: &mut dyn BufRead, out: &mut dyn Write) -> i32 {
    let url = login::login_page(Cli::Claude);
    let _ = write!(
        out,
        "Opening browser to sign in\u{2026}\nIf the browser didn't open, visit:\n\u{1b}]8;;{url}\u{7}{url}\u{1b}]8;;\u{7}\n"
    );
    let mut lines = input.lines();
    loop {
        let _ = write!(out, "Paste code here if prompted > ").and_then(|()| out.flush());
        let Some(Ok(code)) = lines.next() else {
            return 1;
        };
        if !login::code_taken(&code) {
            let _ = writeln!(out, "Invalid code. Please make sure the full code was copied");
            continue;
        }
        return match account.log_in() {
            Ok(_) => {
                let _ = writeln!(out, "Login successful.");
                0
            }
            Err(e) => {
                let _ = writeln!(out, "Login failed: {e}");
                1
            }
        };
    }
}

fn alive(pid: i64) -> bool {
    i32::try_from(pid).is_ok_and(process::is_alive)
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

/// The answer to a control request of `claude -p` (stream-json): the plan's usage, or the models offered.
fn control_answer(request: &Value) -> Value {
    let response = match request.pointer("/request/subtype").and_then(Value::as_str) {
        Some("get_usage") => match Account::current(Cli::Claude).and_then(|a| a.identity()) {
            // Each account's usage is its own (login.rs).
            Some(me) => {
                let at = |h: i64| iso_time(now_ms() + h * 3_600_000);
                let (five_hour, week) = me.used();
                // What a step Limit marked (limits.rs), else what is made up.
                let window = |who: &str, percent: u64, hours: i64| {
                    let marked = super::mock_home().and_then(|h| limits::used(&h, who, now_ms()));
                    match marked {
                        Some((percent, resets)) => json!({ "utilization": percent, "resets_at": iso_time(resets) }),
                        None => json!({ "utilization": percent, "resets_at": at(hours) }),
                    }
                };
                let mut opus = window("claude-opus", 21, 72);
                opus["display_name"] = json!("Opus");
                json!({ "subscription_type": me.plan, "rate_limits": {
                    "five_hour": window("claude", five_hour, 3),
                    "seven_day": { "utilization": week, "resets_at": at(72) },
                    "seven_day_sonnet": window("claude-sonnet", 8, 72),
                    "model_scoped": [opus],
                }})
            }
            None => json!({}),
        },
        Some("initialize") => {
            let models: Vec<Value> = ALIASES
                .iter()
                .map(|&a| {
                    let (id, name) = model_of(Some(a));
                    let fast = !without_fast(&name);
                    let (name, description) = match a {
                        "default" => ("Default (recommended)".into(), format!("{name} · モックのモデル")),
                        _ => (name, "モックのモデル".into()),
                    };
                    let mut model = json!({ "value": a, "resolvedModel": id, "displayName": name, "description": description,
                            "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"] });
                    // Claude Code leaves it out of a model without fast mode.
                    if fast {
                        model["supportsFastMode"] = json!(true);
                    }
                    model
                })
                .collect();
            json!({ "commands": [], "models": models })
        }
        _ => json!({}),
    };
    let id = request.get("request_id").cloned().unwrap_or(Value::Null);
    json!({ "type": "control_response",
            "response": { "subtype": "success", "request_id": id, "response": response } })
}

/// `claude -p …`: the answers to control requests (stream-json) or a turn's title.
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
            if writeln!(out, "{}", control_answer(&v))
                .and_then(|_| out.flush())
                .is_err()
            {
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
    /// The id of the new session.
    pub session_id: Option<String>,
    pub fork: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub settings: Option<Value>,
    /// The screen tools of Gasho's MCP server in --mcp-config (mock_agents/screen.rs).
    pub screen: Option<super::screen::ScreenEnv>,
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
                "--session-id" => a.session_id = value(),
                "--fork-session" => a.fork = true,
                "--model" => a.model = value(),
                "--effort" => a.effort = value(),
                "--permission-mode" => a.permission_mode = value(),
                "--settings" => a.settings = value().and_then(|s| serde_json::from_str(&s).ok()),
                _ => {}
            }
            i += 1;
        }
        a.screen = super::screen::of_claude_args(args);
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
    /// The subagent whose conversation this is (a sidechain, beside the session's), by its id.
    agent: Option<String>,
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
            agent: None,
            last: None,
        }
    }

    /// The conversation of the subagent `agent_id` of this session, as Claude Code keeps it beside the session's:
    /// <project>/<session>/subagents/agent-<id>.jsonl (tokens.rs reads it).
    pub fn sidechain(&self, agent_id: &str) -> Transcript {
        Transcript {
            file: self
                .file
                .with_extension("")
                .join("subagents")
                .join(format!("agent-{agent_id}.jsonl")),
            agent: Some(agent_id.into()),
            ..Transcript::new(PathBuf::new(), &self.session_id, &self.cwd, &self.model)
        }
    }

    fn write(&mut self, mut record: Map<String, Value>, at: i64) {
        let uuid = random_uuid();
        let mut line = Map::new();
        line.insert(
            "parentUuid".into(),
            self.last.clone().map_or(Value::Null, Value::String),
        );
        line.insert("isSidechain".into(), self.agent.is_some().into());
        if let Some(a) = &self.agent {
            line.insert("agentId".into(), a.clone().into());
        }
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

    /// Claude Code's notice to Claude that work in the background has ended, as a message to it.
    pub fn notice(&mut self, text: &str, at: i64) {
        let r = json!({ "type": "user", "origin": { "kind": "task-notification" },
                        "message": { "role": "user", "content": text } });
        self.write(Self::obj(r), at);
    }

    /// The turn stopped at the usage limit `kind`, which is reset at `resets_at` (ms): as Claude Code 2.1.354 writes it.
    pub fn limit_error(&mut self, text: &str, kind: &str, resets_at: i64, at: i64) {
        let r = json!({ "type": "assistant", "isApiErrorMessage": true, "error": "rate_limit",
        "apiError": "usage_limit_reached",
        "apiErrorParams": { "plan_limit_line": text,
            "rate_limit_info": { "status": "rejected", "resetsAt": resets_at / 1000, "rateLimitType": kind } },
        "message": {
            "id": format!("msg_mock_{}", &random_uuid()[..8]), "type": "message", "role": "assistant",
            "model": "<synthetic>", "content": [{ "type": "text", "text": text }],
            "usage": usage_json(&Usage::default()),
        }});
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
        let kept = if error {
            Value::String(format!("Error: {output}"))
        } else {
            json!({ "stdout": output, "stderr": "", "interrupted": false, "isImage": false })
        };
        self.tool_result_kept(tool_id, output, error, kept, at);
    }

    /// The result of a tool of an MCP server, as Claude Code keeps it: its content (texts and images), also as what it
    /// keeps of it.
    pub fn mcp_result(&mut self, tool_id: &str, content: Value, error: bool, at: i64) {
        let r = json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": tool_id, "content": content.clone(), "is_error": error }] },
            "toolUseResult": content,
        });
        self.write(Self::obj(r), at);
    }

    /// A tool's result, with what Claude Code keeps of it (`toolUseResult`), which is the tool's own.
    pub fn tool_result_kept(&mut self, tool_id: &str, output: &str, error: bool, kept: Value, at: i64) {
        let r = json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": tool_id, "content": output, "is_error": error }] },
            "toolUseResult": kept,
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

    /// A slash command run in the terminal and what it printed, as Claude Code 2.1.347 records them.
    pub fn command(&mut self, name: &str, args: &str, printed: &str, at: i64) {
        let caveat = "<local-command-caveat>The command below was run directly in Claude Code, not sent to you as a request, and its output goes straight to the user. It's recorded here as context for later messages.</local-command-caveat>";
        let r = json!({ "type": "user", "isMeta": true, "message": { "role": "user", "content": caveat } });
        self.write(Self::obj(r), at);
        let named = format!(
            "<command-name>/{name}</command-name>\n            <command-message>{name}</command-message>\n            <command-args>{args}</command-args>"
        );
        self.user(&named, at);
        self.user(&format!("<local-command-stdout>{printed}</local-command-stdout>"), at);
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
                    error,
                } => {
                    let tool = format!("toolu_mock_{}", id.replace('-', "_"));
                    t.assistant(&message_id, mcp_use(&tool, name, input), &turn.usage, at);
                    t.tool_result(&tool, output, *error, at + 200);
                }
                // A sample has no question (scenario.rs).
                scenario::Event::Question { .. } => {}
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

/// Claude Code's tools that ask the person for more than a yes (permissions.rs).
const ASK_USER_QUESTION: &str = "AskUserQuestion";
const EXIT_PLAN_MODE: &str = "ExitPlanMode";

/// Claude Code's tool that starts a subagent.
const AGENT: &str = "Agent";

/// AskUserQuestion's input for a question, as Claude writes it: one question, one option picked.
pub fn question_input(q: &scenario::Question) -> Value {
    let options: Vec<Value> = q
        .options
        .iter()
        .map(|o| json!({ "label": o.label, "description": o.description }))
        .collect();
    json!({ "questions": [{ "question": q.question, "header": q.header, "options": options, "multiSelect": false }] })
}

/// What answers the question of AskUserQuestion's `input` (with its answers, as the PermissionRequest hook gives it
/// back in updatedInput; permissions.rs).
pub fn answer_of(input: &Value, q: &scenario::Question) -> Option<String> {
    input
        .pointer("/answers")
        .and_then(|a| a.get(&q.question))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(String::from)
}

/// AskUserQuestion's input with `answer`, as Claude Code makes it when the question is answered in its dialog.
fn with_answer(q: &scenario::Question, answer: &str) -> Value {
    let mut input = question_input(q);
    input["answers"] = json!({ q.question.as_str(): answer });
    input
}

/// What Claude is told of its question answered (the tool's result), as Claude Code says it.
fn answered_text(q: &scenario::Question, answer: &str) -> String {
    format!(
        "User has answered your questions: \"{}\"=\"{answer}\". You can now continue with the user's answers in mind.",
        q.question
    )
}

/// What Claude is told of its plan approved, as Claude Code says it.
fn approved_text(plan: &str) -> String {
    format!(
        "User has approved your plan. You can now start coding. Start with updating your todo list if applicable\n\n## Approved Plan:\n{plan}"
    )
}

/// What Claude is told of a tool refused without a message.
const REFUSED: &str = "The user doesn't want to proceed with this tool use. The tool use was rejected.";

// ---- The hooks and the status line ----

/// A command of Claude Code's settings, as it runs it: with `args`, a program it starts itself, else a line for a shell.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    command: String,
    args: Option<Vec<String>>,
}

/// The hooks of `event` that match `tool`, from Claude Code's settings and from --settings: their commands and
/// timeouts.
pub fn hooks_for(settings: &[Value], event: &str, tool: Option<&str>) -> Vec<(Hook, Duration)> {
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
                let args = h.get("args").and_then(Value::as_array);
                let args = args.map(|a| a.iter().filter_map(|w| w.as_str().map(String::from)).collect());
                let command = command.to_string();
                out.push((Hook { command, args }, Duration::from_secs(timeout)));
            }
        }
    }
    out
}

/// Runs `command` with `input` on its standard input, and gives what it printed; None when it failed or took longer
/// than `timeout`.
pub fn run_command(command: &str, input: &Value, timeout: Duration) -> Option<String> {
    output_of(process::agent_shells(command.as_ref()), input, timeout)
}

fn program(program: &str, args: &[String]) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    c.args(args);
    c
}

/// What the first of `commands` that is there printed, as run_command gives it.
fn output_of(commands: Vec<std::process::Command>, input: &Value, timeout: Duration) -> Option<String> {
    // One at a time: on macOS, std opens a pipe and only then marks it close-on-exec, so that a command started from
    // another thread in between would keep this one's pipes, whose ends then never come while it runs
    // (4rtofl/Gasho.Epic#1580).
    static STARTING: Mutex<()> = Mutex::new(());
    let starting = STARTING.lock().unwrap();
    let mut child = commands.into_iter().find_map(|mut c| {
        c.stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
    })?;
    drop(starting);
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

/// What a PermissionRequest hook decided; None when it said nothing.
pub fn decision_of(output: &str) -> Option<Answer> {
    let v: Value = serde_json::from_str(output.trim()).ok()?;
    let d = v.pointer("/hookSpecificOutput/decision")?;
    match d.get("behavior").and_then(Value::as_str)? {
        "allow" => Some(Answer::Allow(d.get("updatedInput").cloned())),
        "deny" => Some(Answer::Deny {
            stop: d.get("interrupt").and_then(Value::as_bool).unwrap_or(false),
            message: d.get("message").and_then(Value::as_str).map(String::from),
        }),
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
    match gasho_os::tty::size() {
        Some((cols, rows)) if rows > 0 => (cols.into(), rows.into()),
        _ => (50, 50),
    }
}

/// A dialog the screen shows: what it asks, the choice under the cursor, and where its answer goes.
struct Dialog {
    asked: Asked,
    selected: usize,
    answer: mpsc::Sender<Answer>,
}

/// What a dialog asks.
#[derive(Clone, Debug, PartialEq)]
enum Asked {
    /// To run a command (the permission dialog).
    Command(String),
    /// Claude's question (AskUserQuestion).
    Question(scenario::Question),
    /// To approve a plan (ExitPlanMode).
    Plan(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// Allowed, with the tool input to go on with when it is given back (AskUserQuestion's, with its answers).
    Allow(Option<Value>),
    /// Refused: `stop` ends the turn; else Claude is told `message` and goes on.
    Deny { stop: bool, message: Option<String> },
}

const STOP: Answer = Answer::Deny {
    stop: true,
    message: None,
};

const CHOICES: [&str; 3] = [
    "Yes",
    "Yes, and don't ask again for this command",
    "No, and tell Claude what to do differently (esc)",
];

const PLAN_CHOICES: [&str; 3] = [
    "Yes, and auto-accept edits",
    "Yes, manually approve edits",
    "No, keep planning",
];

/// The most lines of a plan the dialog shows: its choices stay on the screen.
const PLAN_LINES: usize = 12;

impl Dialog {
    /// Its choices, in order.
    fn choices(&self) -> Vec<String> {
        match &self.asked {
            Asked::Command(_) => CHOICES.map(String::from).to_vec(),
            Asked::Question(q) => q.options.iter().map(|o| o.label.clone()).collect(),
            Asked::Plan(_) => PLAN_CHOICES.map(String::from).to_vec(),
        }
    }

    /// The answer of the `i`th choice.
    fn choose(&self, i: usize) -> Answer {
        match &self.asked {
            Asked::Command(_) | Asked::Plan(_) if i < 2 => Answer::Allow(None),
            Asked::Question(q) => match q.options.get(i) {
                Some(o) => Answer::Allow(Some(with_answer(q, &o.label))),
                None => STOP,
            },
            _ => STOP,
        }
    }

    /// Its lines at the bottom of a screen `w` columns wide.
    fn lines(&self, w: usize) -> Vec<String> {
        let rule = "─".repeat(w.saturating_sub(1).max(8));
        let mut out = vec![rule];
        let choices = |out: &mut Vec<String>, descriptions: &[&str]| {
            for (i, c) in self.choices().iter().enumerate() {
                let mark = if i == self.selected { "❯" } else { " " };
                out.push(format!(" {mark} {}. {c}", i + 1));
                if let Some(d) = descriptions.get(i).filter(|d| !d.is_empty()) {
                    out.extend(wrap(d, w.saturating_sub(7)).into_iter().map(|l| format!("      {l}")));
                }
            }
        };
        match &self.asked {
            Asked::Command(command) => {
                let dashes = "╌".repeat(w.saturating_sub(1).max(8));
                out.push(" Bash command".into());
                out.push(dashes.clone());
                for l in wrap(command, w.saturating_sub(4)) {
                    out.push(format!("   {l}"));
                }
                out.push(dashes);
                out.push(" Do you want to proceed?".into());
                choices(&mut out, &[]);
                out.push(String::new());
                out.push(" Esc to cancel".into());
            }
            // As Claude Code 2.1.345 draws it (screen.rs, question_dialog): the heading, the question, the options.
            Asked::Question(q) => {
                out.push(format!(" ☐ {}", q.header));
                out.push(String::new());
                for l in q.question.lines().flat_map(|l| wrap(l, w.saturating_sub(2))) {
                    out.push(format!(" {l}"));
                }
                out.push(String::new());
                let descriptions: Vec<&str> = q.options.iter().map(|o| o.description.as_str()).collect();
                choices(&mut out, &descriptions);
                out.push(String::new());
                out.push(" Enter to select · ↑/↓ to navigate · Esc to cancel".into());
            }
            Asked::Plan(plan) => {
                out.push(" Ready to code?".into());
                out.push(String::new());
                out.push(" Here is Claude's plan:".into());
                let shown: Vec<String> = plan.lines().flat_map(|l| wrap(l, w.saturating_sub(4))).collect();
                for l in shown.iter().take(PLAN_LINES) {
                    out.push(format!("   {l}"));
                }
                if shown.len() > PLAN_LINES {
                    out.push("   …".into());
                }
                out.push(String::new());
                out.push(" Would you like to proceed?".into());
                choices(&mut out, &[]);
                out.push(String::new());
                out.push(" Esc to cancel".into());
            }
        }
        out
    }
}

/// What the screen shows.
struct Tui {
    banner: Vec<String>,
    lines: Vec<String>,
    input: String,
    busy: bool,
    dialog: Option<Dialog>,
    /// Ultracode is on: " ultracode " in the rule above the prompt box, as Claude Code writes it.
    ultracode: bool,
    /// Fast mode is on: its `↯` by the prompt (the footer under the box here; Claude Code's documentation says only
    /// "next to the prompt").
    fast: bool,
    /// The permission mode, by the name --permission-mode takes; None (when that was not given) is the manual mode.
    permission_mode: Option<String>,
    /// The mode it was in before plan mode, which it goes back to as it leaves that by itself.
    before_plan: Option<String>,
}

/// The line under the prompt box that says the permission mode, as Claude Code 2.1.327 draws it (the forms
/// screen::permission_mode_shown reads). Without --permission-mode it starts in the manual mode, which it also takes as
/// "default". None for a mode it does not know.
fn mode_line(mode: Option<&str>) -> Option<&'static str> {
    Some(match mode.unwrap_or("manual") {
        "manual" | "default" => "⏸ manual mode on · ? for shortcuts",
        "acceptEdits" => "⏵⏵ accept edits on (shift+tab to cycle)",
        "plan" => "⏸ plan mode on (shift+tab to cycle)",
        "auto" => "⏵⏵ auto mode on (shift+tab to cycle)",
        "dontAsk" => "⏵⏵ don't ask on (shift+tab to cycle)",
        "bypassPermissions" => "⏵⏵ bypass permissions on (shift+tab to cycle)",
        _ => return None,
    })
}

impl Tui {
    /// Puts it in plan mode, or back in the mode it was in.
    fn plan(&mut self, on: bool) {
        if on == (self.permission_mode.as_deref() == Some("plan")) {
            return;
        }
        if on {
            self.before_plan = self.permission_mode.replace("plan".into());
        } else {
            self.permission_mode = self.before_plan.take();
        }
    }

    /// Shift+Tab: the next permission mode, as Claude Code 2.1.358 goes round them.
    fn next_mode(&mut self) {
        let next = match self.permission_mode.as_deref().unwrap_or("manual") {
            "manual" | "default" => "acceptEdits",
            "acceptEdits" => "plan",
            "plan" => "auto",
            _ => "manual",
        };
        self.permission_mode = Some(next.into());
    }

    /// The screen's lines, `w` columns by `h` rows; the placeholder is drawn dim.
    fn render(&self, w: usize, h: usize) -> Vec<String> {
        let rule = "─".repeat(w.saturating_sub(1).max(8));
        let mut bottom: Vec<String> = Vec::new();
        if let Some(d) = &self.dialog {
            bottom.extend(d.lines(w));
        } else {
            // Claude Code shows "<effort> · /effort" there only for a while after a change, which the mock makes none.
            bottom.push(if self.busy {
                "✻ Working… (esc to interrupt)".into()
            } else {
                String::new()
            });
            bottom.push(if self.ultracode {
                format!("{} ultracode ─", "─".repeat(w.saturating_sub(1).max(20) - 12))
            } else {
                rule.clone()
            });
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
            let mode = mode_line(self.permission_mode.as_deref()).unwrap_or("? for shortcuts");
            bottom.push(if self.fast {
                format!("  {mode} · ↯")
            } else {
                format!("  {mode}")
            });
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
        // The tests' turns draw nowhere: the standard output is the test runner's.
        if cfg!(test) {
            return;
        }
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
    ShiftTab,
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
                } else if seq(b"\x1b[Z") {
                    (Key::ShiftTab, 3)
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
    /// The control socket of the gasho-daemon that runs the mock (that of its state folder, which holds the mocks'
    /// folder), where `gasho-daemon session wait` says what the session waits for.
    control: Option<PathBuf>,
    /// Where the sample files that Claude sends are put (files/ in the mocks' folder).
    files: Option<PathBuf>,
    /// The folder of the Reactions' conversations (reactions/ in the mocks' folder; DaemonConfig::reactions_dir), and
    /// the sample folder, where a step Automation has a Reaction run.
    reactions: Option<PathBuf>,
    /// The mocks' folder, where a step OlderPageError leaves its mark for gasho-daemon (mock_agents::fail_older_page).
    home: Option<PathBuf>,
    sample_folder: String,
    /// The work running in the background, in the order it started.
    left: Mutex<Vec<Left>>,
    /// Held by a turn, and by Claude's answer to a notice that work in the background has ended: one at a time.
    turn: Mutex<()>,
    /// The threads that end the work turns left in the background (the tests wait for them).
    ending: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// What gasho-daemon gave it for the screen tools (--mcp-config), when it did.
    screen: Option<super::screen::ScreenEnv>,
    /// The goal /goal gave it last.
    goal: Mutex<Option<String>>,
}

/// Work that a turn left running in the background: a command, or a subagent.
#[derive(Clone, Debug)]
enum Left {
    Shell {
        id: String,
        tool_id: String,
        background: scenario::Background,
    },
    Agent {
        id: String,
        tool_id: String,
        subagent: scenario::Subagent,
    },
}

impl Left {
    fn id(&self) -> &str {
        match self {
            Left::Shell { id, .. } | Left::Agent { id, .. } => id,
        }
    }
}

/// An id of `n` lowercase letters and digits after `head`, as Claude Code names work in the background (b…) and
/// subagents (a…).
fn task_id(head: &str, n: usize) -> String {
    let hex: String = random_uuid().chars().filter(char::is_ascii_alphanumeric).collect();
    format!("{head}{}", &hex[..n])
}

/// What Claude is told of its files sent (SendUserFile's result).
fn sent_text(n: usize) -> String {
    format!("Sent {n} file(s) to the user.")
}

/// The control socket of the gasho-daemon whose mocks' folder is `home` (mock_agents.rs, prepare).
pub fn control_socket(home: &Path) -> Option<PathBuf> {
    home.parent().map(crate::control::control_socket_of)
}

/// Sends `req` to the control socket `file` as `gasho-daemon session …` does, and gives its answer.
fn control_request(file: &Path, req: &Value) -> Result<Value, String> {
    use gasho_os::ipc::blocking::LocalStream;
    let mut c =
        LocalStream::connect(file).map_err(|e| format!("gasho-daemon is not running: {}: {e}", file.display()))?;
    let wait = Some(Duration::from_secs(10));
    let _ = c.set_read_timeout(wait);
    let _ = c.set_write_timeout(wait);
    c.write_all(format!("{req}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut line = String::new();
    std::io::BufReader::new(c)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&line).map_err(|_| format!("a bad answer from {}", file.display()))
}

impl Session {
    /// `gasho-daemon session wait --for … --then …`, as Claude Code runs it in the session: the control socket is told
    /// what it waits for, with the session's id (CLAUDE_CODE_SESSION_ID; control.rs). What the command prints, or why
    /// it failed.
    fn tell_wait(&self, waits_for: &str, then: &str) -> Result<String, String> {
        let file = self
            .control
            .as_ref()
            .ok_or("gasho-daemon is not running: no control socket")?;
        let answer = control_request(file, &crate::control::wait_request(&self.session_id, waits_for, then))?;
        if answer.get("ok") == Some(&Value::Bool(true)) {
            Ok(scenario::wait_output(&self.session_id, waits_for, then))
        } else {
            Err(answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("gasho-daemon refused session wait")
                .to_string())
        }
    }

    /// The Reaction whose conversation this session is: that of its folder, reactions/<id>.
    fn reaction(&self) -> Option<String> {
        let real = |p: &Path| gasho_os::fs::real_path(p).unwrap_or_else(|_| p.to_path_buf());
        let dir = Path::new(&self.cwd);
        let id = dir.file_name()?.to_str()?;
        (real(dir.parent()?) == real(self.reactions.as_deref()?)).then(|| id.to_string())
    }

    /// `gasho-daemon automation …args`, as Claude Code runs it in a Reaction's conversation: its requests go to the
    /// control socket (automation_cli.rs). What the command prints, or why it failed.
    fn run_automation(&self, args: &[String]) -> Result<String, String> {
        let file = self
            .control
            .clone()
            .ok_or("gasho-daemon is not running: no control socket")?;
        let args = args.to_vec();
        // Apart, as `gasho-daemon automation` is: the command waits for its answers in a runtime of its own.
        std::thread::spawn(move || {
            let printed = Mutex::new(String::new());
            let io = crate::automation_cli::AutomationCliIo {
                request: Box::new(|req| {
                    let file = file.clone();
                    Box::pin(async move { control_request(&file, &req) })
                }),
                read_file: Box::new(|f| Err(format!("{f}: the mock reads no file"))),
                read_stdin: Box::new(|_| Err("the mock reads no standard input".into())),
                out: Box::new(|s| printed.lock().unwrap().push_str(s)),
                resolve: Box::new(|p| crate::util::resolve(Path::new(p)).to_string_lossy().into_owned()),
                here_repo: Box::new(|| Box::pin(async { None })),
            };
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(crate::automation_cli::automation_command(&args, &io))?;
            drop(io);
            Ok(printed.into_inner().unwrap())
        })
        .join()
        .map_err(|_| "gasho-daemon automation failed".to_string())?
    }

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
        // Its hooks call the manual mode "default".
        let mode = self.ui.tui.lock().unwrap().permission_mode.clone();
        let mode = mode.filter(|m| m != "manual").unwrap_or_else(|| "default".into());
        m.insert("permission_mode".into(), mode.into());
        m.insert("hook_event_name".into(), event.into());
        m
    }

    /// Starts the hooks of `event` all at once, as Claude Code runs the hooks that match: what each prints comes as it
    /// ends, and the channel closes once all have.
    fn start_hooks(&self, event: &str, tool: Option<&str>, more: Value) -> mpsc::Receiver<String> {
        let mut input = self.hook_input(event);
        if let Value::Object(m) = more {
            input.extend(m);
        }
        let input = Value::Object(input);
        let (tx, rx) = mpsc::channel();
        for (hook, timeout) in hooks_for(&self.settings, event, tool) {
            let (tx, input) = (tx.clone(), input.clone());
            std::thread::spawn(move || {
                let out = match &hook.args {
                    Some(args) => output_of(vec![program(&hook.command, args)], &input, timeout),
                    None => run_command(&hook.command, &input, timeout),
                };
                if let Some(out) = out {
                    let _ = tx.send(out);
                }
            });
        }
        rx
    }

    /// Runs the hooks of `event`, all at once, and gives what each printed once all have ended.
    fn hook(&self, event: &str, tool: Option<&str>, more: Value) -> Vec<String> {
        self.start_hooks(event, tool, more).into_iter().collect()
    }

    fn status(&self, status: &str, waiting_for: Option<&str>) {
        self.registry.lock().unwrap().set(status, waiting_for);
    }

    /// A switch of this session's (/effort ultracode, /fast): the screen changes as `change` says, and the command and
    /// what it `printed` are recorded and shown.
    fn switch(&self, change: impl FnOnce(&mut Tui), name: &str, args: &str, printed: &str) {
        self.transcript.lock().unwrap().command(name, args, printed, now_ms());
        self.ui.with(|t| {
            change(t);
            t.lines.push(format!("❯ /{name} {args}"));
            t.lines.push(format!("  ⎿  {printed}"));
        });
    }

    /// What is switched on in the session.
    fn switches(&self) -> scenario::Switches {
        let tui = self.ui.tui.lock().unwrap();
        scenario::Switches {
            plan: tui.permission_mode.as_deref() == Some("plan"),
            fast: Some(tui.fast),
            goal: self.goal.lock().unwrap().clone(),
            orchestration: self.screen.as_ref().is_some_and(|e| e.orchestration),
        }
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
            "fast_mode": self.ui.tui.lock().unwrap().fast,
        });
        let _ = run_command(command, &input, Duration::from_secs(10));
    }

    fn run_turn(self: &Arc<Self>, prompt: &str) {
        let _turn = self.turn.lock().unwrap();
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
        let mut answer: Option<String> = None;
        // The line of the HTML that was put out last.
        let mut html: Option<String> = None;
        let mut giving = super::orchestration::Giving::in_home(self.home.clone());
        let mut ended = Ended::Done;
        // The work this turn leaves running in the background.
        let mut started: Vec<Left> = Vec::new();
        let say = |text: &str, last_text: &mut String| {
            self.ui.say(format!("⏺ {text}"));
            self.transcript.lock().unwrap().assistant(
                &message_id,
                json!({ "type": "text", "text": text }),
                &usage,
                now_ms(),
            );
            *last_text = text.into();
        };
        for step in steps {
            std::thread::sleep(pace);
            if self.cancel.load(Ordering::SeqCst) {
                ended = Ended::Interrupted;
                break;
            }
            let tool_id = format!("toolu_mock_{}", random_uuid()[..12].replace('-', ""));
            match step {
                Step::Text(text) => {
                    let text = giving.told(&scenario::answered(&text, answer.as_deref(), html.as_deref()));
                    let text = self.switches().told(&text);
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
                        match self.ask(Asked::Command(command.clone()), "Bash", &call) {
                            Answer::Allow(_) => {}
                            Answer::Deny { stop, .. } => {
                                self.transcript
                                    .lock()
                                    .unwrap()
                                    .tool_result(&tool_id, REFUSED, true, now_ms());
                                self.ui.say("  ⎿  拒否されました");
                                if stop {
                                    ended = Ended::Refused;
                                    break;
                                }
                                std::thread::sleep(pace);
                                say(scenario::DECLINED_TEXT, &mut last_text);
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
                Step::Wait { waits_for, then } => {
                    let command = scenario::wait_command(&waits_for, &then);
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
                    // The one command the mock runs as Claude Code would: it tells the daemon what the session waits for.
                    match self.tell_wait(&waits_for, &then) {
                        Ok(output) => {
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &output, false, now_ms());
                            self.ui.say(format!("  ⎿  {}", output.lines().next().unwrap_or("")));
                            let mut done = call;
                            done["tool_response"] = json!({ "stdout": output, "stderr": "", "interrupted": false });
                            self.hook("PostToolUse", Some("Bash"), done);
                        }
                        Err(e) => {
                            let said = format!("Exit code 1\n{e}");
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &said, true, now_ms());
                            self.ui.say(format!("  ⎿  Error: {e}"));
                            let mut failed = call;
                            failed["error"] = said.into();
                            self.hook("PostToolUseFailure", Some("Bash"), failed);
                        }
                    }
                }
                Step::Automation(args) => {
                    let Some(id) = self.reaction() else {
                        say(scenario::NOT_A_REACTION, &mut last_text);
                        break;
                    };
                    let args = scenario::automation_args(&id, &args, &self.sample_folder);
                    let command = scenario::automation_command(&args);
                    let input = json!({ "command": command, "description": "Reaction を決める" });
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        bash_use(&tool_id, &command),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ Bash({command})"));
                    let call = json!({ "tool_name": "Bash", "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some("Bash"), call.clone());
                    // Run as Claude Code runs it: allowed without asking in a Reaction's conversation (session_args.rs).
                    match self.run_automation(&args) {
                        Ok(output) => {
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &output, false, now_ms());
                            self.ui.say(format!("  ⎿  {}", output.lines().next().unwrap_or("")));
                            let mut done = call;
                            done["tool_response"] = json!({ "stdout": output, "stderr": "", "interrupted": false });
                            self.hook("PostToolUse", Some("Bash"), done);
                        }
                        Err(e) => {
                            let said = format!("Exit code 1\n{e}");
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &said, true, now_ms());
                            self.ui.say(format!("  ⎿  Error: {e}"));
                            let mut failed = call;
                            failed["error"] = said.into();
                            self.hook("PostToolUseFailure", Some("Bash"), failed);
                            say(&format!("Reaction を決められませんでした。\n\n{e}"), &mut last_text);
                            break;
                        }
                    }
                }
                Step::Question(q) => {
                    let input = question_input(&q);
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "tool_use", "id": tool_id, "name": ASK_USER_QUESTION, "input": input }),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ {}", q.question));
                    let call = json!({ "tool_name": ASK_USER_QUESTION, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(ASK_USER_QUESTION), call.clone());
                    let given = match self.ask(Asked::Question(q.clone()), ASK_USER_QUESTION, &call) {
                        Answer::Allow(given) => given.and_then(|i| answer_of(&i, &q).map(|a| (i, a))),
                        Answer::Deny { stop: true, .. } => {
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, REFUSED, true, now_ms());
                            ended = Ended::Refused;
                            break;
                        }
                        Answer::Deny { message, .. } => {
                            let said = message.unwrap_or_else(|| REFUSED.into());
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &said, true, now_ms());
                            None
                        }
                    };
                    let Some((given, a)) = given else {
                        std::thread::sleep(pace);
                        say(scenario::UNANSWERED_TEXT, &mut last_text);
                        break;
                    };
                    let kept = json!({ "questions": input["questions"], "answers": given["answers"] });
                    let said = answered_text(&q, &a);
                    self.transcript
                        .lock()
                        .unwrap()
                        .tool_result_kept(&tool_id, &said, false, kept.clone(), now_ms());
                    self.ui.say(format!("  ⎿  · {} → {a}", q.question));
                    let mut done = call;
                    done["tool_input"] = given;
                    done["tool_response"] = kept;
                    self.hook("PostToolUse", Some(ASK_USER_QUESTION), done);
                    answer = Some(a);
                }
                Step::Image(rel) => {
                    let _ = scenario::write_image(&self.cwd, &rel);
                }
                Step::OlderPageError(message) => {
                    if let Some(home) = &self.home {
                        let _ = super::fail_older_page(home, &self.session_id, &message);
                    }
                }
                Step::Plan(plan) => {
                    let input = json!({ "plan": plan });
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "tool_use", "id": tool_id, "name": EXIT_PLAN_MODE, "input": input }),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say("⏺ 計画を書きました。承認を待ちます。");
                    let call = json!({ "tool_name": EXIT_PLAN_MODE, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(EXIT_PLAN_MODE), call.clone());
                    match self.ask(Asked::Plan(plan.clone()), EXIT_PLAN_MODE, &call) {
                        Answer::Allow(_) => {}
                        Answer::Deny { stop, message } => {
                            let said = message.filter(|_| !stop).unwrap_or_else(|| REFUSED.into());
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &said, true, now_ms());
                            self.ui.say("  ⎿  計画は承認されませんでした");
                            if stop {
                                ended = Ended::Refused;
                            } else {
                                std::thread::sleep(pace);
                                say(scenario::PLAN_REFUSED_TEXT, &mut last_text);
                            }
                            break;
                        }
                    }
                    let kept = json!({ "plan": plan, "isAgent": false, "filePath": null });
                    self.transcript.lock().unwrap().tool_result_kept(
                        &tool_id,
                        &approved_text(&plan),
                        false,
                        kept.clone(),
                        now_ms(),
                    );
                    self.ui.say("  ⎿  計画が承認されました");
                    self.ui.with(|t| t.plan(false));
                    // Claude Code's PostToolUse of ExitPlanMode carries no input (permissions.rs, call_key).
                    self.hook(
                        "PostToolUse",
                        Some(EXIT_PLAN_MODE),
                        json!({ "tool_name": EXIT_PLAN_MODE, "tool_input": {}, "tool_use_id": tool_id,
                                "tool_response": kept }),
                    );
                }
                Step::Tool { name, input, output } => {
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
                step @ (Step::Call { .. } | Step::Html(_)) => {
                    let (tool, input, may_refuse, pages) = match step {
                        Step::Call {
                            tool,
                            input,
                            may_refuse,
                        } => (tool, input, may_refuse, None),
                        Step::Html(p) => (HTML_SHOW.to_string(), p.input(), false, Some(p)),
                        _ => unreachable!("one of the two"),
                    };
                    let input = giving.input(&tool, input);
                    let refused = super::screen::refused_text(&tool);
                    let tool_name = mcp_name(&tool);
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        mcp_use(&tool_id, &tool, &input),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ gasho - {tool} (MCP)"));
                    let call = json!({ "tool_name": tool_name, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(&tool_name), call);
                    // As Claude Code calls it: the session waits for its answer (the person's, too).
                    let Some(called) =
                        super::html::call(self.screen.as_ref(), pages.as_ref(), &self.cwd, pace, &tool, &input)
                    else {
                        // Claude Code has no such tool: it was not given to the session.
                        let said = format!("Error: No such tool available: {tool_name}");
                        self.transcript
                            .lock()
                            .unwrap()
                            .tool_result(&tool_id, &said, true, now_ms());
                        self.ui.say(format!("  ⎿  {said}"));
                        say(
                            &super::screen::no_tools_text(&tool, super::mock_home().as_deref()),
                            &mut last_text,
                        );
                        break;
                    };
                    html = super::html::line_of(&called).or(html);
                    giving.heard(&tool, &called);
                    let content = called.claude_content();
                    self.transcript
                        .lock()
                        .unwrap()
                        .mcp_result(&tool_id, content.clone(), called.error(), now_ms());
                    for line in called.shown().lines() {
                        self.ui.say(format!("  ⎿  {line}"));
                    }
                    if called.error() {
                        self.hook(
                            "PostToolUseFailure",
                            Some(&tool_name),
                            json!({ "tool_name": tool_name, "tool_input": input, "tool_use_id": tool_id,
                                    "error": called.text() }),
                        );
                        if !may_refuse {
                            say(refused, &mut last_text);
                            break;
                        }
                    } else {
                        self.hook(
                            "PostToolUse",
                            Some(&tool_name),
                            json!({ "tool_name": tool_name, "tool_input": input, "tool_use_id": tool_id,
                                    "tool_response": content }),
                        );
                    }
                }
                Step::SendFile { files, caption } => {
                    let paths = self.put_samples(&files);
                    let mut input = json!({ "files": paths.as_ref().map_or_else(|_| files.clone(), Clone::clone),
                                            "status": "normal" });
                    if let Some(c) = &caption {
                        input["caption"] = c.clone().into();
                    }
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "tool_use", "id": tool_id, "name": crate::media::SEND_FILE_TOOL, "input": input }),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ SendUserFile({})", files.join(", ")));
                    let tool = crate::media::SEND_FILE_TOOL;
                    let call = json!({ "tool_name": tool, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(tool), call.clone());
                    match paths {
                        Ok(paths) => {
                            let said = sent_text(paths.len());
                            self.transcript.lock().unwrap().tool_result_kept(
                                &tool_id,
                                &said,
                                false,
                                json!({ "files": paths }),
                                now_ms(),
                            );
                            self.ui.say(format!("  ⎿  {said}"));
                            let mut done = call;
                            done["tool_response"] = json!({ "files": paths });
                            self.hook("PostToolUse", Some(tool), done);
                        }
                        Err(e) => {
                            self.transcript
                                .lock()
                                .unwrap()
                                .tool_result(&tool_id, &e, true, now_ms());
                            self.ui.say(format!("  ⎿  Error: {e}"));
                            let mut failed = call;
                            failed["error"] = e.into();
                            self.hook("PostToolUseFailure", Some(tool), failed);
                        }
                    }
                }
                Step::Background(background) => {
                    let id = task_id("b", 8);
                    let mut input = json!({ "command": background.command, "run_in_background": true });
                    if let Some(d) = &background.description {
                        input["description"] = d.clone().into();
                    }
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "tool_use", "id": tool_id, "name": "Bash", "input": input }),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ Bash({})", background.command));
                    let call = json!({ "tool_name": "Bash", "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some("Bash"), call.clone());
                    let said = format!(
                        "Command running in background with ID: {id}. Output is being written to: {}",
                        self.output_file(&id)
                    );
                    let kept = json!({ "stdout": "", "stderr": "", "interrupted": false, "isImage": false,
                                       "backgroundTaskId": id });
                    self.transcript
                        .lock()
                        .unwrap()
                        .tool_result_kept(&tool_id, &said, false, kept.clone(), now_ms());
                    self.ui.say(format!("  ⎿  Running in the background ({id})"));
                    let mut done = call;
                    done["tool_response"] = kept;
                    self.hook("PostToolUse", Some("Bash"), done);
                    let left = Left::Shell {
                        id,
                        tool_id: tool_id.clone(),
                        background,
                    };
                    self.left.lock().unwrap().push(left.clone());
                    started.push(left);
                }
                Step::Subagent(subagent) => {
                    let id = task_id("a", 16);
                    let mut input = json!({ "description": subagent.description, "prompt": subagent.prompt,
                                            "subagent_type": subagent.kind });
                    if subagent.background {
                        input["run_in_background"] = true.into();
                    }
                    self.transcript.lock().unwrap().assistant(
                        &message_id,
                        json!({ "type": "tool_use", "id": tool_id, "name": AGENT, "input": input }),
                        &usage,
                        now_ms(),
                    );
                    self.ui.say(format!("⏺ {AGENT}({})", subagent.description));
                    let call = json!({ "tool_name": AGENT, "tool_input": input, "tool_use_id": tool_id });
                    self.hook("PreToolUse", Some(AGENT), call.clone());
                    let (said, kept) = if subagent.background {
                        let said = format!(
                            "Async agent launched successfully.\nagentId: {id} (This is an internal ID for your use, do not mention it to user.)\nThe agent is working in the background. You will be notified automatically when it completes."
                        );
                        let kept = json!({ "isAsync": true, "status": "async_launched", "agentId": id,
                                           "description": subagent.description, "prompt": subagent.prompt });
                        (said, kept)
                    } else {
                        // Its turn waits for it: the call is open while it works.
                        self.run_subagent(&id, &subagent, &usage);
                        let kept = json!({ "status": "completed", "prompt": subagent.prompt, "agentId": id,
                                           "content": [{ "type": "text", "text": subagent.result }],
                                           "totalDurationMs": 4000, "totalTokens": usage.total(),
                                           "totalToolUseCount": 0, "usage": usage_json(&usage) });
                        (subagent.result.clone(), kept)
                    };
                    self.transcript
                        .lock()
                        .unwrap()
                        .tool_result_kept(&tool_id, &said, false, kept.clone(), now_ms());
                    self.ui.say(if subagent.background {
                        format!("  ⎿  Running in the background ({id})")
                    } else {
                        "  ⎿  Done".to_string()
                    });
                    let mut done = call;
                    done["tool_response"] = kept;
                    self.hook("PostToolUse", Some(AGENT), done);
                    if subagent.background {
                        let left = Left::Agent {
                            id,
                            tool_id: tool_id.clone(),
                            subagent,
                        };
                        self.left.lock().unwrap().push(left.clone());
                        started.push(left);
                    }
                }
                Step::PlanMode(on) => self.ui.with(|t| t.plan(on)),
                Step::AutoMode => self.ui.with(|t| t.permission_mode = Some("auto".into())),
                Step::Limit(l) => {
                    let limit = limits::Claude::of(&self.transcript.lock().unwrap().model);
                    let home = self.home.as_deref();
                    if let Some(at) = home.and_then(|h| limits::step(h, limit.who, l, now_ms())) {
                        let resets = crate::orchestration::limits::local_time(at).unwrap_or_default();
                        let text = format!("You've hit your {} limit · resets {resets}", limit.name);
                        let mut transcript = self.transcript.lock().unwrap();
                        transcript.limit_error(&text, limit.kind, at, now_ms());
                        drop(transcript);
                        self.ui.say(format!("⎿  {text}"));
                        ended = Ended::Failed("rate_limit".into());
                        break;
                    }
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
        self.status(self.rest_status(), None);
        if !started.is_empty() {
            let me = self.clone();
            let handle = std::thread::spawn(move || {
                for left in started {
                    std::thread::sleep(scenario::background_time());
                    me.end_left(&left);
                }
            });
            self.ending.lock().unwrap().push(handle);
        }
    }

    /// Claude Code's state once a turn has ended: busy while subagents run on in the background, "shell" while only
    /// commands do (which Gasho shows as idle; sessions.rs), else idle.
    fn rest_status(&self) -> &'static str {
        let left = self.left.lock().unwrap();
        if left.iter().any(|l| matches!(l, Left::Agent { .. })) {
            "busy"
        } else if left.is_empty() {
            "idle"
        } else {
            "shell"
        }
    }

    /// Puts the sample files `names` (scenario::SAMPLES) where Claude sends them from, and gives their paths.
    fn put_samples(&self, names: &[String]) -> Result<Vec<String>, String> {
        let dir = self.files.as_ref().ok_or("the mock has no folder for its files")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        names
            .iter()
            .map(|name| {
                let bytes = scenario::sample(name).ok_or_else(|| format!("no sample file {name}"))?;
                let file = dir.join(name);
                if std::fs::read(&file).ok().as_deref() != Some(bytes) {
                    std::fs::write(&file, bytes).map_err(|e| format!("{}: {e}", file.display()))?;
                }
                Ok(file.to_string_lossy().into_owned())
            })
            .collect()
    }

    /// The file a command in the background writes its output to, as Claude Code tells Claude.
    fn output_file(&self, id: &str) -> String {
        let t = self.transcript.lock().unwrap();
        t.file
            .with_extension("")
            .join("tasks")
            .join(format!("{id}.output"))
            .to_string_lossy()
            .into_owned()
    }

    /// Writes the conversation of the subagent `agent_id`, a piece at a time: it is given its prompt, works, and
    /// answers its result, which the SubagentStop hooks are told. `usage` is what each of its replies counts.
    fn run_subagent(&self, agent_id: &str, s: &scenario::Subagent, usage: &Usage) {
        let pace = scenario::pace();
        let mut side = self.transcript.lock().unwrap().sidechain(agent_id);
        side.user(&s.prompt, now_ms());
        let message_id = format!("msg_mock_{}", &random_uuid()[..12]);
        std::thread::sleep(pace * 3);
        side.assistant(
            &message_id,
            json!({ "type": "text", "text": format!("{}を始めます。", s.description) }),
            usage,
            now_ms(),
        );
        std::thread::sleep(pace * 3);
        side.assistant(
            &message_id,
            json!({ "type": "text", "text": s.result }),
            usage,
            now_ms(),
        );
        self.hook(
            "SubagentStop",
            None,
            json!({ "stop_hook_active": false, "agent_id": agent_id, "agent_type": s.kind,
                    "agent_transcript_path": side.file.to_string_lossy(), "last_assistant_message": s.result }),
        );
    }

    /// Ends work that a turn left running in the background, as Claude Code does: its notice comes to Claude as a
    /// message (the subagent's conversation ends first), and Claude answers it.
    fn end_left(self: &Arc<Self>, left: &Left) {
        let _turn = self.turn.lock().unwrap();
        self.status("busy", None);
        self.ui.with(|t| t.busy = true);
        let usage = Usage {
            input: 40,
            output: 30,
            cache_read: 12_000,
            cache_creation: 0,
        };
        let (title, notice) = match left {
            Left::Shell {
                id,
                tool_id,
                background,
            } => {
                let title = background.title().to_string();
                let notice = format!(
                    "<task-notification>\n<task-id>{id}</task-id>\n<tool-use-id>{tool_id}</tool-use-id>\n<output-file>{}</output-file>\n<status>completed</status>\n<summary>Background command \"{title}\" completed (exit code 0)</summary>\n</task-notification>",
                    self.output_file(id)
                );
                (title, notice)
            }
            Left::Agent { id, tool_id, subagent } => {
                self.run_subagent(id, subagent, &usage);
                let title = subagent.description.clone();
                let notice = format!(
                    "<task-notification>\n<task-id>{id}</task-id>\n<tool-use-id>{tool_id}</tool-use-id>\n<status>completed</status>\n<summary>Agent \"{title}\" completed</summary>\n<result>{}</result>\n</task-notification>",
                    subagent.result
                );
                (title, notice)
            }
        };
        self.left.lock().unwrap().retain(|l| l.id() != left.id());
        self.transcript.lock().unwrap().notice(&notice, now_ms());
        self.ui.say(format!("  ⎿  {title}: done"));
        self.hook("UserPromptSubmit", None, json!({ "prompt": notice }));
        std::thread::sleep(scenario::pace());
        let text = scenario::ended_text(&title);
        self.ui.say(format!("⏺ {text}"));
        let message_id = format!("msg_mock_{}", &random_uuid()[..12]);
        self.transcript.lock().unwrap().assistant(
            &message_id,
            json!({ "type": "text", "text": text }),
            &usage,
            now_ms(),
        );
        self.hook(
            "Stop",
            None,
            json!({ "stop_hook_active": false, "last_assistant_message": text }),
        );
        self.ui.with(|t| t.busy = false);
        self.status(self.rest_status(), None);
    }

    /// Asks the person (`asked`, for the call of `tool`): the dialog on the screen and the PermissionRequest hooks,
    /// whichever answers first. A hook that says nothing leaves the dialog to the keys.
    fn ask(self: &Arc<Self>, asked: Asked, tool: &str, call: &Value) -> Answer {
        let (tx, rx) = mpsc::channel();
        self.status("waiting", Some("permission prompt"));
        let command = matches!(asked, Asked::Command(_));
        self.ui.with(|t| {
            t.dialog = Some(Dialog {
                asked,
                selected: 0,
                answer: tx.clone(),
            })
        });
        {
            let (me, call, tx, tool) = (self.clone(), call.clone(), tx.clone(), tool.to_string());
            std::thread::spawn(move || {
                let mut more = call;
                if command {
                    more["permission_suggestions"] = json!([{
                        "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "touch:*" }],
                        "behavior": "allow", "destination": "localSettings",
                    }]);
                }
                // The first decision answers: the other hooks run on, and gasho-daemon answers them too (one card of a
                // question that reached it twice; permissions.rs).
                for out in me.start_hooks("PermissionRequest", Some(&tool), more) {
                    if let Some(a) = decision_of(&out) {
                        let _ = tx.send(a);
                        return;
                    }
                }
            });
        }
        drop(tx);
        let answer = loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(a) => break a,
                Err(RecvTimeoutError::Timeout) if self.cancel.load(Ordering::SeqCst) => break STOP,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break STOP,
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

/// Whether the mock asks about its folder `cwd` (orchestration::UNTRUSTED_DIR). What was answered is not kept: the
/// question can be seen again.
fn is_untrusted(cwd: &Path) -> bool {
    let own = super::mock_home().map(|h| h.join(super::orchestration::UNTRUSTED_DIR));
    own.and_then(|d| gasho_os::fs::real_path(d).ok())
        .is_some_and(|d| cwd.starts_with(d))
}

/// Claude Code's question whether to trust the folder `cwd`, of which it points out the permissions it allows, as
/// 2.1.348 drew it (screen::trust_question reads it).
pub(crate) fn trust_question(cwd: &str, on_yes: bool) -> Vec<String> {
    let (no, yes) = if on_yes { (' ', '❯') } else { ('❯', ' ') };
    format!(
        " Accessing workspace:

 {cwd}

 Quick safety check: Is this a project you
 created or one you trust? (Like your own code, a
 well-known open source project, or work from
 your team). If not, take a moment to review
 what's in this folder first.

 Claude Code'll be able to read, edit, and
 execute files here.

 ⚠ This folder pre-approves 2 tool permissions in
 .claude/settings.json:
   Bash(npm run *), Bash(git push *)
 These will apply without asking. Only proceed if
 you trust this configuration.

 Security guide

 {no} No, exit
 {yes} Yes, I trust this folder

 Enter to confirm · Esc to cancel"
    )
    .lines()
    .map(String::from)
    .collect()
}

/// Asks whether to trust `cwd` (trust_question) until `keys` answer. Only Enter on its "Yes, …" does.
fn is_told_to_trust(cwd: &str, keys: &mut impl Read, draw: &mut dyn FnMut(Vec<String>)) -> bool {
    let mut on_yes = false;
    let mut pending = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        draw(trust_question(cwd, on_yes));
        match keys.read(&mut buf) {
            Ok(n) if n > 0 => pending.extend_from_slice(&buf[..n]),
            _ => return false,
        }
        let (pressed, rest) = keys_of(&pending);
        pending = rest;
        for key in pressed {
            match key {
                Key::Up => on_yes = false,
                Key::Down => on_yes = true,
                Key::Enter => return on_yes,
                Key::Esc => return false,
                _ => {}
            }
        }
    }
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
            let id = args.session_id.clone().unwrap_or_else(random_uuid);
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
            ultracode: false,
            fast: false,
            permission_mode: args.permission_mode.clone(),
            before_plan: None,
        }),
    });
    let _raw = gasho_os::tty::Raw::on();
    // Before the handlers: a signal ends it while it asks.
    if args.resume.is_none() && is_untrusted(Path::new(&cwd)) {
        let mut draw = |lines: Vec<String>| {
            let (w, _) = size();
            let lines: Vec<String> = lines.iter().flat_map(|l| wrap(l, w)).collect();
            print!("\x1b[2J\x1b[H{}", lines.join("\r\n"));
            let _ = std::io::stdout().flush();
        };
        if !is_told_to_trust(&cwd, &mut std::io::stdin(), &mut draw) {
            return Ok(());
        }
    }
    process::when_told(&ENDING);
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
        control: super::mock_home().as_deref().and_then(control_socket),
        files: super::mock_home().map(|h| h.join("files")),
        reactions: super::mock_home().map(|h| h.join("reactions")),
        home: super::mock_home(),
        sample_folder: super::sample_folder(),
        left: Mutex::default(),
        turn: Mutex::default(),
        ending: Mutex::default(),
        screen: args.screen.clone(),
        goal: Mutex::default(),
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
        let count = d.choices().len();
        let answer = match key {
            Key::Up => {
                d.selected = d.selected.saturating_sub(1);
                None
            }
            Key::Down => {
                d.selected = (d.selected + 1).min(count - 1);
                None
            }
            Key::Enter => Some(d.choose(d.selected)),
            Key::Esc => Some(STOP),
            Key::Text(t) => match t.parse::<usize>() {
                Ok(n) if (1..=count).contains(&n) => Some(d.choose(n - 1)),
                _ => None,
            },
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
        Key::ShiftTab => tui.next_mode(),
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
            "plan" if arg.trim().is_empty() => {
                session.switch(|t| t.plan(true), "plan", "", "Enabled plan mode");
            }
            // The turn that starts on the goal is its message.
            "goal" if !arg.trim().is_empty() => {
                *session.goal.lock().unwrap() = scenario::goal_of(text);
                queue.lock().unwrap().push_back(text.to_string());
                let _ = work.send(());
            }
            "effort" if matches!(words(arg).as_slice(), ["ultracode", "on" | "off"]) => {
                let on = words(arg)[1] == "on";
                let effort = session.transcript.lock().unwrap().effort.clone();
                let effort = effort.unwrap_or_else(|| "high".into());
                let printed = if on {
                    format!("Ultracode on (this session only): dynamic workflows on every task. Effort stays {effort}.")
                } else {
                    format!("Ultracode off. Effort stays {effort}.")
                };
                let args = format!("ultracode {}", words(arg)[1]);
                session.switch(|t| t.ultracode = on, "effort", &args, &printed);
            }
            "fast" if matches!(words(arg).as_slice(), ["on" | "off"]) => {
                let on = words(arg)[0] == "on";
                // Claude Code switches a session on a model without fast mode to Opus; the mock keeps its model and
                // refuses, as Claude Code refuses an account without usage credits.
                let refused = on && without_fast(&session.model_name);
                let printed = if refused {
                    "Fast mode unavailable: this session's model has no fast mode".to_string()
                } else {
                    format!("Fast mode {}", if on { "ON" } else { "OFF" })
                };
                session.switch(
                    |t| {
                        if !refused {
                            t.fast = on;
                        }
                    },
                    "fast",
                    words(arg)[0],
                    &printed,
                );
                session.report_status();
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

/// The words of a command's arguments.
fn words(arg: &str) -> Vec<&str> {
    arg.split_whitespace().collect()
}

/// Whether a model has no fast mode (Sonnet, Haiku), by its name.
fn without_fast(model: &str) -> bool {
    let m = model.to_lowercase();
    m.contains("sonnet") || m.contains("haiku")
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
                        Some("tool_use") => match b.get("name").and_then(Value::as_str) {
                            Some("Bash") | None => {
                                let c = b.pointer("/input/command").and_then(Value::as_str).unwrap_or("");
                                out.push(format!("⏺ Bash({c})"));
                            }
                            Some(name) => out.push(format!("⏺ {name}")),
                        },
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The line an idle mock Claude Code started with `--permission-mode` (None: without it) draws under its prompt box.
#[cfg(all(test, unix))]
pub(crate) fn footer_for_tests(permission_mode: Option<&str>) -> String {
    let tui = Tui {
        banner: Vec::new(),
        lines: Vec::new(),
        input: String::new(),
        busy: false,
        dialog: None,
        ultracode: false,
        fast: false,
        permission_mode: permission_mode.map(String::from),
        before_plan: None,
    };
    tui.render(50, 50).pop().unwrap_or_default()
}

/// Runs the turn that answers `prompt` in a session `session_id` in `cwd`, with no hooks, whose transcript is
/// `transcript` and whose sample files go in `files` (files/ of the mocks' folder); then the work it left in the
/// background, to its end.
#[cfg(all(test, unix))]
pub fn run_for_tests(transcript: &Path, session_id: &str, cwd: &str, files: &Path, prompt: &str) {
    let dir = transcript.parent().unwrap();
    let s = Arc::new(Session {
        ui: Arc::new(Ui {
            tui: Mutex::new(Tui {
                banner: Vec::new(),
                lines: Vec::new(),
                input: String::new(),
                busy: false,
                dialog: None,
                ultracode: false,
                fast: false,
                permission_mode: None,
                before_plan: None,
            }),
        }),
        registry: Mutex::new(Registry {
            file: dir.join(format!("{session_id}.registry.json")),
            base: Map::new(),
        }),
        transcript: Mutex::new(Transcript::new(transcript.into(), session_id, cwd, "claude-opus-5-5")),
        settings: Vec::new(),
        status_line: None,
        session_id: session_id.into(),
        cwd: cwd.into(),
        model_name: "Opus 5.5".into(),
        cancel: AtomicBool::new(false),
        turns: Mutex::new(0),
        cost: Mutex::new(0.0),
        tokens: Mutex::new(Usage::default()),
        control: None,
        files: Some(files.into()),
        reactions: None,
        home: files.parent().map(Path::to_path_buf),
        sample_folder: cwd.into(),
        left: Mutex::default(),
        turn: Mutex::default(),
        ending: Mutex::default(),
        screen: None,
        goal: Mutex::default(),
    });
    s.run_turn(prompt);
    s.finish();
}

#[cfg(all(test, unix))]
impl Session {
    /// Waits for the work the turns left in the background to end.
    fn finish(&self) {
        let ending: Vec<_> = self.ending.lock().unwrap().drain(..).collect();
        for h in ending {
            h.join().unwrap();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A folder of the mocks with an account of Claude Code in it, as gasho-daemon makes it (mock_agents::prepare).
    fn mocks_with_account() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let dir = mocks.join("accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(mocks.join("claude")).unwrap();
        (t, mocks, dir)
    }

    #[test]
    fn the_models_are_answered_as_claude_code_does_so_that_they_are_known_before_any_session_has_run() {
        let request: Value = serde_json::from_str(&crate::model_catalog::request()).unwrap();
        let catalog = crate::model_catalog::catalog_of(&control_answer(&request).to_string()).unwrap();
        let values: Vec<&str> = catalog.iter().map(|m| m.value.as_str()).collect();
        assert_eq!(values, crate::model_catalog::ALIASES);
        for m in &catalog[1..] {
            // A session started on it is on the model of that name.
            assert_eq!(model_of(Some(&m.value)).1, m.display_name);
            assert!(m.effort_levels.is_some());
        }
        // An input's `fast` goes by it (busy.rs, model_without_fast).
        let fast = catalog.iter().filter(|m| m.fast == Some(true));
        assert_eq!(
            fast.map(|m| m.value.as_str()).collect::<Vec<_>>(),
            ["default", "opus", "fable"]
        );
    }

    #[test]
    fn auth_login_gives_the_url_asks_again_after_a_short_code_and_logs_the_account_in_as_gasho_daemon_reads_it() {
        let (_t, mocks, dir) = mocks_with_account();
        let account = Account::of(Cli::Claude, &mocks, Some(&dir));
        let (said, code) = auth_status(&account);
        assert_eq!(code, 1);
        assert_eq!(
            crate::accounts::claude_state_of(&said.to_string()).status,
            gasho_protocol::AgentStatus::LoginRequired
        );
        let mut out = Vec::new();
        let code = auth_login(&account, &mut "abc\n4/0AbCdEfGh#state\n".as_bytes(), &mut out);
        assert_eq!(code, 0);
        let out = String::from_utf8(out).unwrap();
        // What accounts.rs waits for: the URL, and the question; asked again after the short code.
        assert_eq!(
            crate::accounts::url_in(&out).as_deref(),
            Some("https://example.com/gasho-mock-login?agent=claude")
        );
        assert_eq!(out.matches(crate::accounts::CLAUDE_ASKS).count(), 2);
        assert!(out.contains("Invalid code"));
        let st = crate::accounts::claude_state_of(&auth_status(&account).0.to_string());
        assert_eq!(st.status, gasho_protocol::AgentStatus::Available);
        assert_eq!(st.email.as_deref(), Some("claude-1@example.com"));
        assert_eq!(st.plan.as_deref(), Some("pro"));
        // Only its login file, which gasho-daemon keeps of the folder (accounts.rs's CLAUDE_OWN).
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, [".credentials.json"]);
        // "home" is another account.
        let home =
            crate::accounts::claude_state_of(&auth_status(&Account::of(Cli::Claude, &mocks, None)).0.to_string());
        assert_eq!(home.email.as_deref(), Some(login::HOME_EMAIL));
    }

    #[test]
    fn auth_login_ends_without_a_login_when_its_terminal_closes() {
        let (_t, mocks, dir) = mocks_with_account();
        let account = Account::of(Cli::Claude, &mocks, Some(&dir));
        assert_eq!(auth_login(&account, &mut "ab\n".as_bytes(), &mut Vec::new()), 1);
        assert_eq!(account.identity(), None);
    }

    use crate::screen::{
        Screen, at_bottom, banner_model, permission_mode_shown, prompt_box_lines, prompt_fast, prompt_holds,
        prompt_rule_ultracode, read_screen, status_line, typed_in_box,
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
            ultracode: false,
            fast: false,
            permission_mode: None,
            before_plan: None,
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
    fn the_permission_mode_it_started_in_is_read_from_under_the_box_as_claude_codes_fast_mode_or_not() {
        let mut t = tui();
        let modes = [
            (None, Some("manual")),
            (Some("default"), Some("manual")),
            (Some("manual"), Some("manual")),
            (Some("acceptEdits"), Some("acceptEdits")),
            (Some("plan"), Some("plan")),
            (Some("auto"), Some("auto")),
            (Some("dontAsk"), Some("dontAsk")),
            // Read as none on purpose (screen::permission_mode_shown).
            (Some("bypassPermissions"), None),
        ];
        for fast in [false, true] {
            t.fast = fast;
            for (flag, read) in modes {
                t.permission_mode = flag.map(String::from);
                let s = &screen_of(&t).plain;
                assert_eq!(permission_mode_shown(s), read, "{flag:?}, fast {fast}");
                assert_eq!(prompt_fast(s), fast, "{flag:?}");
            }
        }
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
            asked: Asked::Command(scenario::testing::asked_command()),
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
        let (keys, rest) = keys_of("あ\x1b[200~a\rb\x1b[201~\r\x1b\x1b[A\x1b[Z\x7f\x15".as_bytes());
        assert_eq!(
            keys,
            vec![
                Key::Text("あ".into()),
                Key::Paste("a\nb".into()),
                Key::Enter,
                Key::Esc,
                Key::Up,
                Key::ShiftTab,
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
            "--permission-mode".into(),
            "manual".into(),
            "--settings".into(),
            r#"{"statusLine":{"command":"s"}}"#.into(),
        ]);
        assert_eq!(a.resume.as_deref(), Some("abc"));
        assert!(a.fork);
        assert_eq!(a.model.as_deref(), Some("sonnet"));
        assert_eq!(a.permission_mode.as_deref(), Some("manual"));
        assert_eq!(a.settings.unwrap()["statusLine"]["command"], "s");
        assert_eq!(model_of(Some("sonnet")).0, "claude-sonnet-5-5");
        let new = Args::of(&["--session-id".into(), "abc".into()]);
        assert_eq!((new.session_id.as_deref(), new.resume), (Some("abc"), None));
    }

    #[test]
    fn hooks_are_found_by_event_and_matcher_and_a_decision_is_read_from_what_they_print() {
        let settings = vec![
            json!({ "hooks": { "PermissionRequest": [{ "hooks": [{ "type": "command", "command": "a", "timeout": 3600 }] }] } }),
            json!({ "hooks": { "PermissionRequest": [{ "matcher": "AskUserQuestion", "hooks": [{ "type": "command", "command": "b" }] }] } }),
        ];
        let found = hooks_for(&settings, "PermissionRequest", Some("Bash"));
        let a = Hook {
            command: "a".into(),
            args: None,
        };
        assert_eq!(found, vec![(a, Duration::from_secs(3600))]);
        assert_eq!(
            hooks_for(&settings, "PermissionRequest", Some("AskUserQuestion")).len(),
            2
        );
        assert_eq!(
            decision_of(
                r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#
            ),
            Some(Answer::Allow(None))
        );
        assert_eq!(
            decision_of(r#"{"hookSpecificOutput":{"decision":{"behavior":"deny","interrupt":true}}}"#),
            Some(STOP)
        );
        assert_eq!(
            decision_of(r#"{"hookSpecificOutput":{"decision":{"behavior":"allow","updatedInput":{"a":1}}}}"#),
            Some(Answer::Allow(Some(json!({ "a": 1 }))))
        );
        assert_eq!(
            decision_of(r#"{"hookSpecificOutput":{"decision":{"behavior":"deny","message":"m","interrupt":false}}}"#),
            Some(Answer::Deny {
                stop: false,
                message: Some("m".into())
            })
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
            [
                "ask.md",
                "background.md",
                "error.md",
                "figures.md",
                "files.md",
                "g2-choose.md",
                "g2-draw.md",
                "g2-live.md",
                "g2-move.md",
                "g2-solid.md",
                "g2-sound.md",
                "g2-wrong.md",
                "handoff.md",
                "html-blocked.md",
                "html-lost.md",
                "html-making.md",
                "html-plan.md",
                "html.md",
                "images.md",
                "leave-plan.md",
                "limit-near.md",
                "limit.md",
                "long.md",
                "older-page-error.md",
                "orchestrate-ask.md",
                "orchestrate-limit.md",
                "orchestrate-mixed.md",
                "orchestrate-near.md",
                "orchestrate-read.md",
                "orchestrate-stop.md",
                "orchestrate-trust.md",
                "orchestrate-worktree.md",
                "plain.md",
                "plan.md",
                "question.md",
                "reaction.md",
                "screen-operate.md",
                "screen-refused.md",
                "screen.md",
                "steps.md",
                "subagent.md",
                "switches.md",
                "turn-ask.md",
                "turn-done.md",
                "wait.md"
            ]
        );
    }

    // ---- The turns that wait: the wait, Claude's question and the plan ----

    const SID: &str = "00000000-0000-4000-8000-0000000000aa";

    /// A session of the mock in `dir`, whose PermissionRequest hook keeps what it is given in hook-input.json and
    /// prints hook-answer.json; `control` is its control socket.
    fn session_in(dir: &Path, control: Option<PathBuf>) -> Arc<Session> {
        session_at(dir, control, "/w")
    }

    /// As session_in, in the folder `cwd`.
    fn session_at(dir: &Path, control: Option<PathBuf>, cwd: &str) -> Arc<Session> {
        let hook = format!("cat > '{0}/hook-input.json'; cat '{0}/hook-answer.json'", dir.display());
        let settings =
            vec![json!({ "hooks": { "PermissionRequest": [{ "hooks": [{ "type": "command", "command": hook }] }] } })];
        Arc::new(Session {
            ui: Arc::new(Ui { tui: Mutex::new(tui()) }),
            registry: Mutex::new(Registry {
                file: dir.join("1.json"),
                base: Map::new(),
            }),
            transcript: Mutex::new(Transcript::new(dir.join("t.jsonl"), SID, cwd, "claude-opus-5-5")),
            settings,
            status_line: None,
            session_id: SID.into(),
            cwd: cwd.into(),
            model_name: "Opus 5.5".into(),
            cancel: AtomicBool::new(false),
            turns: Mutex::new(0),
            cost: Mutex::new(0.0),
            tokens: Mutex::new(Usage::default()),
            control,
            files: Some(dir.join("files")),
            reactions: Some(dir.join("reactions")),
            home: Some(dir.to_path_buf()),
            sample_folder: "/w".into(),
            left: Mutex::default(),
            turn: Mutex::default(),
            ending: Mutex::default(),
            screen: None,
            goal: Mutex::default(),
        })
    }

    #[test]
    fn ultracode_and_fast_mode_switch_as_claude_codes_do_and_gasho_reads_them_from_the_screen_transcript_and_status_line()
     {
        let dir = tempfile::tempdir().unwrap();
        let reported = dir.path().join("status.json");
        let s = Arc::new(Session {
            status_line: Some(format!("cat > '{}'", reported.display())),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        let queue = Mutex::new(VecDeque::new());
        let (work, _rx) = mpsc::channel();
        let look = |s: &Arc<Session>| {
            let screen = screen_of(&s.ui.tui.lock().unwrap());
            assert_eq!(typed_in_box(&screen).as_deref(), Some(""));
            let (_, meta) = parsed(&records(dir.path()));
            let status: Value = serde_json::from_str(&std::fs::read_to_string(&reported).unwrap()).unwrap();
            (
                prompt_rule_ultracode(&screen.plain),
                prompt_fast(&screen.plain),
                meta.ultracode,
                meta.fast,
                status["fast_mode"].clone(),
            )
        };
        for text in ["/effort ultracode on", "/fast on"] {
            assert!(!submit(&s, &queue, &work, text));
        }
        // Answered at once, as Claude Code's own commands: no turn.
        assert!(queue.lock().unwrap().is_empty());
        assert_eq!(look(&s), (Some(true), true, Some(true), Some(true), json!(true)));
        for text in ["/effort ultracode off", "/fast off"] {
            assert!(!submit(&s, &queue, &work, text));
        }
        assert_eq!(look(&s), (Some(false), false, Some(false), Some(false), json!(false)));
        // A model without fast mode: refused with Claude Code's words, and the reason is read.
        let dir2 = tempfile::tempdir().unwrap();
        let sonnet = Arc::new(Session {
            model_name: "Sonnet 5.5".into(),
            ..Arc::try_unwrap(session_in(dir2.path(), None)).ok().unwrap()
        });
        assert!(!submit(&sonnet, &queue, &work, "/fast on"));
        assert!(!sonnet.ui.tui.lock().unwrap().fast);
        let (_, meta) = parsed(&records(dir2.path()));
        assert_eq!(meta.fast, None);
        assert!(meta.fast_refused.unwrap().starts_with("Fast mode unavailable"));
        // Other commands are still the mock's to refuse.
        assert!(!submit(&s, &queue, &work, "/fast"));
        assert!(
            s.ui.tui
                .lock()
                .unwrap()
                .lines
                .last()
                .unwrap()
                .contains("モックでは使えません")
        );
    }

    /// The transcript's records.
    // 4rtofl/Gasho.Daemon#585
    #[test]
    fn plan_and_a_goal_are_switched_as_claude_codes_and_told_and_plan_is_left_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let hooked = dir.path().join("prompts.jsonl");
        let hook = json!({ "type": "command", "command": format!("cat >> '{0}'; echo >> '{0}'", hooked.display()) });
        let mut session = Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap();
        session
            .settings
            .push(json!({ "hooks": { "UserPromptSubmit": [{ "hooks": [hook] }] } }));
        let s = Arc::new(session);
        let (queue, (work, _rx)) = (Mutex::new(VecDeque::new()), mpsc::channel());
        let send = |text: &str| {
            assert!(!submit(&s, &queue, &work, text));
            let next = queue.lock().unwrap().pop_front();
            if let Some(prompt) = next {
                s.run_turn(&prompt);
            }
            said(dir.path()).last().cloned().unwrap_or_default()
        };
        let shown = || permission_mode_shown(&screen_of(&s.ui.tui.lock().unwrap()).plain);

        let first = send("/mock:switches");
        assert!(
            first.contains("- Plan：オフ\n- Fast：オフ\n- ゴール：なし\n- オーケストレーションの道具：なし"),
            "{first}"
        );
        // Shift+Tab goes round the modes, and /plan goes to plan mode from any.
        let round: Vec<_> = (0..4)
            .map(|_| {
                on_key(&s, &queue, &work, Key::ShiftTab);
                shown().unwrap()
            })
            .collect();
        assert_eq!(round, ["acceptEdits", "plan", "auto", "manual"]);
        on_key(&s, &queue, &work, Key::ShiftTab);
        send("/plan");
        assert_eq!(shown(), Some("plan"));
        send("/goal 試験をすべて通す");
        let then = send("/mock:switches");
        assert!(
            then.contains("- Plan：オン\n- Fast：オフ\n- ゴール：試験をすべて通す"),
            "{then}"
        );
        // Back in the mode it was in before.
        let left = send("/mock:leave-plan");
        assert!(left.contains("- Plan：オフ"), "{left}");
        assert_eq!(shown(), Some("acceptEdits"));
        send("/mock:switches");

        // Its hooks say the mode, which is how gasho-daemon hears of it without the screen.
        let text = std::fs::read_to_string(&hooked).unwrap();
        let heard: Vec<(String, String)> = text
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .map(|v| {
                let s = |k: &str| v[k].as_str().unwrap().to_string();
                (s("prompt"), s("permission_mode"))
            })
            .collect();
        let of = |prompt: &str, mode: &str| (prompt.to_string(), mode.to_string());
        assert_eq!(
            heard,
            [
                of("/mock:switches", "default"),
                of("/goal 試験をすべて通す", "plan"),
                of("/mock:switches", "plan"),
                of("/mock:leave-plan", "plan"),
                of("/mock:switches", "acceptEdits"),
            ]
        );
    }

    fn records(dir: &Path) -> Vec<Value> {
        std::fs::read_to_string(dir.join("t.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The texts Claude wrote, in order.
    fn said(dir: &Path) -> Vec<String> {
        records(dir)
            .iter()
            .filter(|r| r["type"] == "assistant")
            .filter_map(|r| {
                r.pointer("/message/content/0/text")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect()
    }

    /// The results of the tools, in order: (content, is_error).
    fn results(dir: &Path) -> Vec<(String, bool)> {
        records(dir)
            .iter()
            .filter_map(|r| {
                let b = r.pointer("/message/content/0").filter(|b| b["type"] == "tool_result")?;
                Some((b["content"].as_str()?.to_string(), b["is_error"].as_bool()?))
            })
            .collect()
    }

    /// What Gasho answers a PermissionRequest of `tool` with `input` (permissions.rs), as its hook prints it: the
    /// request is read as gasho-daemon reads Claude Code's, then answered. Also the request as Gasho's card shows it.
    fn gasho_answers(
        tool: &str,
        input: &Value,
        decision: gasho_protocol::PermissionDecision,
        details: crate::permissions::AnswerDetails,
    ) -> (String, gasho_protocol::PermissionRequestInfo) {
        let mut held = crate::permissions::PermissionRequests::default();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let payload = json!({ "hook_event_name": "PermissionRequest", "session_id": SID, "tool_name": tool,
                              "tool_input": input });
        let (id, _) = held.add(&payload, tx, 0);
        let card = held.of(SID).unwrap().remove(0);
        held.answer(SID, &id.unwrap(), decision, details).unwrap();
        (rx.try_recv().unwrap().unwrap().to_string(), card)
    }

    fn picked(i: i64) -> crate::permissions::AnswerDetails {
        crate::permissions::AnswerDetails {
            answers: Some(vec![gasho_protocol::QuestionAnswer {
                picked: vec![gasho_protocol::Int(i)],
                text: None,
            }]),
            ..Default::default()
        }
    }

    fn question() -> scenario::Question {
        match scenario::all()
            .get("question")
            .unwrap()
            .steps
            .iter()
            .find(|s| matches!(s, Step::Question(_)))
        {
            Some(Step::Question(q)) => q.clone(),
            s => panic!("{s:?}"),
        }
    }

    // The question is AskUserQuestion: its PermissionRequest is Gasho's card of the question, and Gasho's answer (in
    // updatedInput) is what the turn goes on with.
    #[test]
    fn claudes_question_is_asked_through_the_hook_as_gashos_card_and_its_answer_is_quoted_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let q = question();
        let (answer, card) = gasho_answers(
            ASK_USER_QUESTION,
            &question_input(&q),
            gasho_protocol::PermissionDecision::Allow,
            picked(1),
        );
        let asked = card.questions.unwrap();
        assert_eq!(asked[0].question, q.question);
        assert_eq!(asked[0].header.as_deref(), Some(q.header.as_str()));
        let labels: Vec<&str> = asked[0].options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["表", "箇条書き", "文章"]);
        std::fs::write(dir.path().join("hook-answer.json"), answer).unwrap();
        let s = session_in(dir.path(), None);
        s.run_turn("/mock:question");
        // The hook was given the call as Claude Code gives it.
        let given: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("hook-input.json")).unwrap()).unwrap();
        assert_eq!(given["tool_name"], ASK_USER_QUESTION);
        assert_eq!(given["tool_input"], question_input(&q));
        assert_eq!(given["session_id"], SID);
        let texts = said(dir.path());
        assert!(texts[1].starts_with("「箇条書き」でまとめます。"), "{texts:?}");
        assert!(texts.last().unwrap().contains("答え：箇条書き"), "{texts:?}");
        assert!(results(dir.path())[0].0.contains("=\"箇条書き\""));
        // gasho-daemon reads the question from the transcript, and then its answer.
        let r = records(dir.path());
        let used = r
            .iter()
            .find(|r| r.pointer("/message/content/0/name") == Some(&json!(ASK_USER_QUESTION)))
            .unwrap();
        assert_eq!(used["message"]["content"][0]["input"], question_input(&q));
        let kept = r
            .iter()
            .find_map(|r| r.get("toolUseResult").filter(|k| k.get("answers").is_some()))
            .unwrap();
        assert_eq!(kept["answers"][&q.question], "箇条書き");
    }

    // Refused in Gasho (deny, which stops the turn), the question stops the turn; refused with a message, the turn
    // ends with the words of a question not answered.
    #[test]
    fn claudes_question_refused_stops_the_turn() {
        let q = question();
        let dir = tempfile::tempdir().unwrap();
        let (answer, _) = gasho_answers(
            ASK_USER_QUESTION,
            &question_input(&q),
            gasho_protocol::PermissionDecision::Deny,
            Default::default(),
        );
        std::fs::write(dir.path().join("hook-answer.json"), answer).unwrap();
        session_in(dir.path(), None).run_turn("/mock:question");
        assert_eq!(said(dir.path()).len(), 1);
        let last = records(dir.path()).pop().unwrap();
        assert_eq!(last["message"]["content"], "[Request interrupted by user for tool use]");

        let dir = tempfile::tempdir().unwrap();
        let (answer, _) = gasho_answers(
            ASK_USER_QUESTION,
            &question_input(&q),
            gasho_protocol::PermissionDecision::Deny,
            crate::permissions::AnswerDetails {
                message: Some("あとで決めます".into()),
                ..Default::default()
            },
        );
        std::fs::write(dir.path().join("hook-answer.json"), answer).unwrap();
        session_in(dir.path(), None).run_turn("/mock:question");
        assert_eq!(said(dir.path()).last().unwrap(), scenario::UNANSWERED_TEXT);
        assert!(results(dir.path())[0].0.contains("あとで決めます"));
    }

    // The plan is ExitPlanMode: its PermissionRequest is Gasho's card of the plan. Approved, the turn goes on; refused,
    // it stops.
    #[test]
    fn the_plan_is_approved_through_the_hook_as_gashos_card_and_a_refusal_stops_the_turn() {
        let plan = match scenario::all()
            .get("plan")
            .unwrap()
            .steps
            .iter()
            .find(|s| matches!(s, Step::Plan(_)))
        {
            Some(Step::Plan(p)) => p.clone(),
            s => panic!("{s:?}"),
        };
        let input = json!({ "plan": plan });
        use gasho_protocol::PermissionDecision::{Allow, Deny};
        for (decision, message, last) in [
            (Allow, None, "計画どおりに終えました"),
            (Deny, None, "[Request interrupted by user for tool use]"),
            (Deny, Some("やめておきます"), scenario::PLAN_REFUSED_TEXT),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let details = crate::permissions::AnswerDetails {
                message: message.map(String::from),
                ..Default::default()
            };
            let (answer, card) = gasho_answers(EXIT_PLAN_MODE, &input, decision, details);
            assert_eq!(card.plan.as_deref(), Some(plan.as_str()));
            assert_eq!(card.summary.as_deref(), Some("見本の計画"));
            std::fs::write(dir.path().join("hook-answer.json"), answer).unwrap();
            session_in(dir.path(), None).run_turn("/mock:plan");
            let given: Value =
                serde_json::from_str(&std::fs::read_to_string(dir.path().join("hook-input.json")).unwrap()).unwrap();
            assert_eq!(given["tool_name"], EXIT_PLAN_MODE);
            assert_eq!(given["tool_input"], input);
            let r = records(dir.path());
            let shown = match r.last().unwrap()["type"].as_str() {
                Some("user") => r.last().unwrap()["message"]["content"].as_str().unwrap().to_string(),
                _ => said(dir.path()).pop().unwrap(),
            };
            assert!(shown.starts_with(last), "{decision:?} {shown}");
        }
    }

    // The wait is `gasho-daemon session wait`, run as Claude Code runs it: a Bash call, whose run tells the control
    // socket session.wait with the session's id (control.rs). Then the long text, and the turn ends.
    #[test]
    fn the_wait_tells_the_control_socket_with_the_sessions_id_and_the_turn_ends_with_the_long_text() {
        use std::os::unix::net::UnixListener;
        for ok in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("control.sock");
            let listener = UnixListener::bind(&socket).unwrap();
            let heard = std::thread::spawn(move || {
                let (mut c, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(c.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let answer = if ok {
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": "not enabled" })
                };
                c.write_all(format!("{answer}\n").as_bytes()).unwrap();
                serde_json::from_str::<Value>(&line).unwrap()
            });
            session_in(dir.path(), Some(socket)).run_turn("/mock:wait");
            let (waits_for, then) = match scenario::all().get("wait").unwrap().steps.iter().find_map(|s| match s {
                Step::Wait { waits_for, then } => Some((waits_for.clone(), then.clone())),
                _ => None,
            }) {
                Some(w) => w,
                None => panic!("a wait"),
            };
            assert_eq!(
                heard.join().unwrap(),
                crate::control::wait_request(SID, &waits_for, &then)
            );
            let r = records(dir.path());
            let commands: Vec<&str> = r
                .iter()
                .filter_map(|r| r.pointer("/message/content/0/input/command").and_then(Value::as_str))
                .collect();
            assert_eq!(commands[1], scenario::wait_command(&waits_for, &then));
            let (result, error) = results(dir.path())[1].clone();
            if ok {
                assert_eq!((result, error), (scenario::wait_output(SID, &waits_for, &then), false));
            } else {
                assert!(error && result.contains("not enabled"), "{result}");
            }
            let last = said(dir.path()).pop().unwrap();
            assert!(last.lines().filter(|l| l.starts_with("- ")).count() >= 3, "{last}");
        }
        // With no control socket, the command fails as it does without a gasho-daemon.
        let dir = tempfile::tempdir().unwrap();
        session_in(dir.path(), None).run_turn("/mock:wait");
        assert!(results(dir.path())[1].1);
    }

    // In a Reaction's conversation, `gasho-daemon automation edit <its id> …` defines it over the control socket, as
    // the command does (automation_cli.rs); elsewhere the mock says it is no Reaction's and does nothing.
    #[test]
    fn a_reactions_conversation_defines_it_with_the_automation_command_and_another_session_does_not() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("control.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let heard = std::thread::spawn(move || {
            let mut heard = Vec::new();
            for _ in 0..2 {
                let (mut c, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(c.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let req: Value = serde_json::from_str(&line).unwrap();
                let answer = match req["op"].as_str() {
                    Some("automation.list") => json!({ "ok": true, "active": true,
                        "automations": [{ "id": "r1", "name": "朝", "draft": true, "enabled": false }] }),
                    _ => json!({ "ok": true, "automation": { "id": "r1", "name": "朝", "enabled": true } }),
                };
                c.write_all(format!("{answer}\n").as_bytes()).unwrap();
                heard.push(req);
            }
            heard
        });
        let folder = dir.path().join("reactions").join("r1");
        std::fs::create_dir_all(&folder).unwrap();
        session_at(dir.path(), Some(socket.clone()), folder.to_str().unwrap()).run_turn("/mock:reaction");
        let heard = heard.join().unwrap();
        assert_eq!(heard[0]["op"], "automation.list");
        assert_eq!(
            heard[1],
            json!({ "op": "automation.update", "id": "r1", "automation": { "name": "朝",
                "trigger": { "type": "schedule", "at": "09:00", "days": ["mon", "tue", "wed", "thu", "fri"] },
                "folder": { "type": "path", "path": "/w" }, "prompt": "/cur" } })
        );
        let r = records(dir.path());
        let commands: Vec<&str> = r
            .iter()
            .filter_map(|r| r.pointer("/message/content/0/input/command").and_then(Value::as_str))
            .collect();
        assert_eq!(
            commands,
            [
                "gasho-daemon automation edit r1 --on schedule --at 09:00 --days 'mon,tue,wed,thu,fri' --cwd /w --prompt /cur"
            ]
        );
        assert!(!results(dir.path())[0].1);
        assert!(said(dir.path()).pop().unwrap().starts_with("決めました。"));

        // Not a Reaction's folder: nothing is run.
        let other = tempfile::tempdir().unwrap();
        session_at(other.path(), Some(socket), "/w").run_turn("/mock:reaction");
        assert!(results(other.path()).is_empty());
        assert_eq!(said(other.path()).pop().unwrap(), scenario::NOT_A_REACTION);
    }

    // The images: the PNG written in the session's folder before the text that shows it, and no tool shown for it.
    #[test]
    fn the_images_write_the_png_in_the_folder_of_the_session_before_the_text() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        session_at(dir.path(), None, work.to_str().unwrap()).run_turn("画像を見せて");
        assert_eq!(
            std::fs::read(work.join("gasho-mock/mock-image.png")).unwrap(),
            scenario::IMAGE
        );
        assert!(results(dir.path()).is_empty());
        let said = said(dir.path());
        assert!(
            matches!(&said[..], [one] if one.contains("![無い画像](gasho-mock/missing-image.png)")),
            "{said:?}"
        );
    }

    // Claude Code's dialog of a question and of a plan, as gasho-daemon reads the screen: the question is one, the
    // plan's choices are not a permission's; the keys pick an option.
    #[test]
    fn the_dialogs_of_the_question_and_the_plan_are_read_as_claude_codes_and_the_keys_answer_them() {
        let q = question();
        let mut t = tui();
        let (tx, rx) = mpsc::channel();
        t.dialog = Some(Dialog {
            asked: Asked::Question(q.clone()),
            selected: 0,
            answer: tx.clone(),
        });
        let s = screen_of(&t).plain;
        let found = crate::screen::question_dialog(&s).unwrap();
        assert_eq!(found.question.as_deref(), Some(q.question.as_str()));
        assert!(crate::dialogs::permission_dialog(&s).is_none());
        let d = t.dialog.as_ref().unwrap();
        assert_eq!(d.choose(2), Answer::Allow(Some(with_answer(&q, "文章"))));
        assert_eq!(answer_of(&with_answer(&q, "文章"), &q).as_deref(), Some("文章"));
        t.dialog = Some(Dialog {
            asked: Asked::Plan("# 計画\n".repeat(40)),
            selected: 0,
            answer: tx,
        });
        let s = screen_of(&t).plain;
        assert!(crate::dialogs::permission_dialog(&s).is_none());
        assert!(s.contains("❯ 1. Yes, and auto-accept edits"));
        assert!(s.contains("3. No, keep planning"));
        let d = t.dialog.as_ref().unwrap();
        assert_eq!(d.choose(0), Answer::Allow(None));
        assert_eq!(d.choose(2), STOP);
        drop(rx);
    }

    // ---- Files sent, work in the background, subagents ----

    /// The entries gasho-daemon makes of the records `r` (transcript.rs, parse_record), and what it knows after them.
    fn parsed(r: &[Value]) -> (Vec<gasho_protocol::TranscriptEntry>, crate::transcript::TranscriptMeta) {
        let mut meta = crate::transcript::TranscriptMeta::default();
        let entries = r
            .iter()
            .filter_map(|r| crate::transcript::parse_record(r, &mut meta))
            .collect();
        (entries, meta)
    }

    /// Where the first record whose content holds a notice of Claude Code's is.
    fn first_notice(r: &[Value]) -> usize {
        r.iter()
            .position(|r| r["origin"]["kind"] == "task-notification")
            .expect("a notice")
    }

    // The files are SendUserFile's: put by the mock in its folder, and read by gasho-daemon as the files sent, each
    // shown as what it is (images, a video, other files) and read whole as the Gasho screen asks for them.
    #[tokio::test]
    async fn the_files_are_sent_with_send_user_file_from_the_mocks_folder_shown_as_what_they_are_and_read_whole() {
        use gasho_protocol::{SentFileKind, TranscriptBlock};
        let dir = tempfile::tempdir().unwrap();
        session_in(dir.path(), None).run_turn("/mock:files");
        let (entries, meta) = parsed(&records(dir.path()));
        let sent: Vec<gasho_protocol::SentFiles> = entries
            .iter()
            .flat_map(|e| e.blocks.iter())
            .filter_map(|b| match b {
                TranscriptBlock::ToolUse { sent: Some(s), .. } => Some(s.clone()),
                _ => None,
            })
            .collect();
        let kinds: Vec<Vec<SentFileKind>> = sent.iter().map(|s| s.files.iter().map(|f| f.kind).collect()).collect();
        use SentFileKind::{File, Image, Video};
        assert_eq!(kinds, [vec![Image, Video], vec![File, File]]);
        assert_eq!(
            sent[0].caption.as_deref(),
            Some("見本の画像と動画（モックが置いたファイルです）")
        );
        let files = dir.path().join("files");
        let paths: Vec<String> = sent
            .iter()
            .flat_map(|s| s.files.iter().map(|f| f.path.clone()))
            .collect();
        assert_eq!(
            meta.sent_files.unwrap().into_iter().collect::<Vec<_>>(),
            paths,
            "the only files the screen may read"
        );
        for (path, mime) in paths.iter().zip([
            "image/png",
            "video/mp4",
            "application/octet-stream",
            "application/octet-stream",
        ]) {
            let name = Path::new(path).file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(Path::new(path), files.join(&name));
            let part = crate::media::read_media_part(
                path,
                gasho_protocol::Int(0),
                gasho_protocol::Int(crate::media::MAX_MEDIA_PART),
            )
            .await
            .unwrap();
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.decode(&part.data).unwrap();
            assert_eq!(bytes, scenario::sample(&name).unwrap(), "{name}");
            assert_eq!(part.mime, mime, "{name}");
        }
        // Sent again, the files are the same ones, written over.
        session_in(dir.path(), None).run_turn("/mock:files");
        assert_eq!(std::fs::read_dir(&files).unwrap().count(), 4);
    }

    // The commands in the background are Bash with run_in_background: gasho-daemon lists each from its result while
    // Claude Code says only commands run ("shell"), and takes it as ended at Claude Code's notice, which Claude answers.
    #[test]
    fn the_commands_in_the_background_are_listed_from_their_results_until_claude_codes_notices_that_they_ended() {
        use crate::transcript::{ClaudeState, running_tasks};
        let dir = tempfile::tempdir().unwrap();
        let s = session_in(dir.path(), None);
        s.run_turn("/mock:background");
        s.finish();
        assert_eq!(s.rest_status(), "idle");
        let r = records(dir.path());
        let (_, meta) = parsed(&r[..first_notice(&r)]);
        let listed = meta.background.list();
        let shown: Vec<(gasho_protocol::BackgroundTaskKind, &str, Option<&str>)> = listed
            .iter()
            .map(|t| (t.kind, t.title.as_str(), t.command.as_deref()))
            .collect();
        use gasho_protocol::BackgroundTaskKind::Shell;
        assert_eq!(
            shown,
            [
                (Shell, "試験を流す", Some("npm test")),
                (Shell, "ビルドする", Some("npm run build"))
            ]
        );
        let shell = ClaudeState {
            status: Some("shell".into()),
            at: None,
        };
        assert_eq!(running_tasks(&listed, &shell, None).len(), 2);
        // Each notice ends its command, and is a note of the conversation, not something the person said.
        let (entries, meta) = parsed(&r);
        assert!(meta.background.list().is_empty());
        let notes: Vec<String> = entries
            .iter()
            .filter(|e| e.role == gasho_protocol::TranscriptEntryRole::System)
            .filter_map(|e| match e.blocks.first() {
                Some(gasho_protocol::TranscriptBlock::Text { text, .. }) => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            notes,
            [
                "Background command \"試験を流す\" completed (exit code 0)",
                "Background command \"ビルドする\" completed (exit code 0)"
            ]
        );
        let texts = said(dir.path());
        assert_eq!(
            texts[texts.len() - 2..],
            [scenario::ended_text("試験を流す"), scenario::ended_text("ビルドする")]
        );
    }

    // A subagent is Agent: its own conversation is written aside (a sidechain, whose tokens are the session's too), its
    // call is open while it works, and one in the background is listed until Claude Code's notice that it ended.
    #[tokio::test]
    async fn a_subagents_conversation_is_written_aside_and_one_in_the_background_is_listed_until_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let s = session_in(dir.path(), None);
        s.run_turn("/mock:subagent");
        s.finish();
        assert_eq!(s.rest_status(), "idle");
        let r = records(dir.path());
        let calls: Vec<usize> = r
            .iter()
            .enumerate()
            .filter(|(_, r)| r.pointer("/message/content/0/name") == Some(&json!(AGENT)))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(calls.len(), 2);
        // While the first works, its call is open (the screen shows it at work).
        let (_, meta) = parsed(&r[..=calls[0]]);
        let open = meta.open_calls.unwrap();
        assert_eq!(open.last().unwrap().name, AGENT);
        assert_eq!(open.last().unwrap().input["description"], "README を読む");
        let (_, meta) = parsed(&r[..calls[1]]);
        assert!(meta.open_calls.unwrap_or_default().is_empty());
        assert!(
            meta.background.list().is_empty(),
            "a subagent that ran in the turn started nothing"
        );
        // The one in the background, until the notice.
        let (_, meta) = parsed(&r[..first_notice(&r)]);
        let listed = meta.background.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, gasho_protocol::BackgroundTaskKind::Agent);
        assert_eq!(listed[0].title, "試験の書き方を調べる");
        let (_, meta) = parsed(&r);
        assert!(meta.background.list().is_empty());
        // Their conversations, beside the session's, as Claude Code keeps them.
        let ids: Vec<String> = r
            .iter()
            .filter_map(|r| r["toolUseResult"]["agentId"].as_str().map(String::from))
            .collect();
        assert_eq!(ids.len(), 2);
        for (id, (prompt, result)) in ids.iter().zip([
            ("README.md を読んで", "- 見本のリポジトリです"),
            ("tests の中を見て", "- 試験は tests の下に"),
        ]) {
            let file = dir.path().join("t").join("subagents").join(format!("agent-{id}.jsonl"));
            let side: Vec<Value> = std::fs::read_to_string(&file)
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            assert!(
                side.iter()
                    .all(|r| r["isSidechain"] == true && r["agentId"] == id.as_str() && r["sessionId"] == SID)
            );
            let (entries, _) = parsed(&side);
            assert!(entries.iter().all(|e| e.is_sidechain == Some(true)));
            assert!(side[0]["message"]["content"].as_str().unwrap().starts_with(prompt));
            let last = side.last().unwrap()["message"]["content"][0]["text"].as_str().unwrap();
            assert!(last.starts_with(result), "{last}");
        }
        // The tokens of the session count its subagents' replies.
        let mut with = crate::tokens::TokenCounter::new(dir.path().join("t.jsonl"), None);
        with.update().await;
        let alone = tempfile::tempdir().unwrap();
        std::fs::copy(dir.path().join("t.jsonl"), alone.path().join("t.jsonl")).unwrap();
        let mut without = crate::tokens::TokenCounter::new(alone.path().join("t.jsonl"), None);
        without.update().await;
        assert!(with.totals().output > without.totals().output);
        let texts = said(dir.path());
        assert_eq!(texts.last().unwrap(), &scenario::ended_text("試験の書き方を調べる"));
    }

    // Claude's question reaches Gasho through two PermissionRequest hooks: gasho-daemon's relay in the settings file,
    // and the terminal host's question hook in --settings. Claude Code runs them at once, so gasho-daemon makes one card
    // of the two (permissions.rs, add), and its one answer goes to both; the turn goes on at the first.
    #[test]
    fn claudes_question_through_two_hooks_at_once_is_one_card_of_gasho_and_one_answer_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_path_buf();
        // Each waits for its answer while there is the folder, so that none runs on after the test.
        let hook = |n: u32| {
            format!(
                "cat > '{0}/in-{n}.json'; while [ ! -f '{0}/out-{n}.json' ]; do [ -d '{0}' ] || exit 1; sleep 0.02; done; \
                 cat '{0}/out-{n}.json'",
                d.display()
            )
        };
        // Under another name until all of it is written: the hook reads the file as soon as it is there.
        let give = |n: u32, answer: &str| {
            let part = d.join(format!("out-{n}.part"));
            std::fs::write(&part, answer).unwrap();
            std::fs::rename(&part, d.join(format!("out-{n}.json"))).unwrap();
        };
        let mut s = Arc::try_unwrap(session_in(&d, None)).ok().unwrap();
        s.settings = vec![
            json!({ "hooks": { "PermissionRequest": [{ "hooks": [{ "type": "command", "command": hook(1), "timeout": 3600 }] }] } }),
            json!({ "hooks": { "PermissionRequest": [{ "matcher": ASK_USER_QUESTION,
                                                        "hooks": [{ "type": "command", "command": hook(2), "timeout": 3600 }] }] } }),
        ];
        let s = Arc::new(s);
        let (ended, end) = mpsc::channel();
        let turn = {
            let s = s.clone();
            std::thread::spawn(move || {
                s.run_turn("/mock:question");
                let _ = ended.send(());
            })
        };
        // Both run before either is answered.
        let given = |n: u32| -> Option<Value> {
            serde_json::from_str(&std::fs::read_to_string(d.join(format!("in-{n}.json"))).ok()?).ok()
        };
        let start = std::time::Instant::now();
        while given(1).is_none() || given(2).is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the two hooks did not run at once"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // As gasho-daemon holds them: one card, whose one answer goes to both.
        let mut held = crate::permissions::PermissionRequests::default();
        let mut replies = Vec::new();
        for n in [1, 2] {
            let mut payload = given(n).unwrap();
            payload["hook_event_name"] = "PermissionRequest".into();
            let (tx, rx) = tokio::sync::oneshot::channel();
            held.add(&payload, tx, 0);
            replies.push(rx);
        }
        let cards = held.of(SID).unwrap();
        assert_eq!(cards.len(), 1);
        held.answer(SID, &cards[0].id, gasho_protocol::PermissionDecision::Allow, picked(0))
            .unwrap();
        let answers: Vec<String> = replies
            .iter_mut()
            .map(|r| r.try_recv().unwrap().unwrap().to_string())
            .collect();
        assert_eq!(answers[0], answers[1]);
        // The first hook's answer is enough: the turn goes on while the other has not yet printed it.
        give(1, &answers[0]);
        // Far longer than a turn takes (under a second): a turn that waits on fails the test, and does not hold up CI.
        let limit = Duration::from_secs(60);
        if end.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            panic!(
                "the turn did not end in {limit:?} after hook 1 was given its answer (out-1.json): it waits for what hook 1 \
                 prints, while hook 2 waits for out-2.json; said so far: {:?}",
                said(&d)
            );
        }
        turn.join().unwrap();
        let texts = said(&d);
        assert!(texts[1].starts_with("「表」でまとめます。"), "{texts:?}");
        give(2, &answers[1]);
    }

    // ---- The screens (the Beta feature senju) ----

    // Each screen tool goes to gasho-daemon's control socket with the key of --mcp-config, as `gasho-daemon mcp` sends
    // it, and its answer is kept as Claude Code keeps an MCP tool's, its screenshot too: gasho-daemon reads it as a
    // call of mcp__gasho__screen_* and its result. A refusal ends the turn; a session given no screen tools says so.
    #[test]
    fn the_screen_tools_go_to_the_control_socket_and_a_refusal_ends_the_turn() {
        use super::super::screen::testing::{fake_daemon, refused_answer, shot_answer};
        let devices =
            json!({ "content": [{ "type": "text", "text": "- モックの Senju（つながっている）" }], "isError": false });
        let d = fake_daemon(vec![devices, shot_answer(), shot_answer()]);
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Session {
            screen: Some(d.env.clone()),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        s.run_turn("/mock:screen");
        let tools: Vec<String> = d
            .asked
            .lock()
            .unwrap()
            .iter()
            .map(|a| a["tool"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(tools, ["screen_devices", "screen_screenshot", "screen_zoom"]);
        assert!(
            d.asked
                .lock()
                .unwrap()
                .iter()
                .all(|a| a["op"] == "screen.call" && a["key"] == "key-1")
        );
        let r = records(dir.path());
        let used: Vec<&str> = r
            .iter()
            .filter_map(|r| r.pointer("/message/content/0").filter(|b| b["type"] == "tool_use"))
            .filter_map(|b| b["name"].as_str())
            .collect();
        assert_eq!(
            used,
            [
                "mcp__gasho__screen_devices",
                "mcp__gasho__screen_screenshot",
                "mcp__gasho__screen_zoom"
            ]
        );
        let shot = r
            .iter()
            .filter_map(|r| r.pointer("/message/content/0").filter(|b| b["type"] == "tool_result"))
            .nth(1)
            .unwrap();
        assert_eq!(shot["content"][0]["source"]["media_type"], "image/png");
        let (entries, _) = parsed(&r);
        let shown = serde_json::to_string(&entries).unwrap();
        assert!(
            shown.contains("[image]\\nモックの Senju（つながっている）の画面"),
            "{shown}"
        );
        assert!(
            said(dir.path())
                .pop()
                .unwrap()
                .starts_with("画面を撮って、一部を拡大しました")
        );

        // A refusal of the click: the turn ends there, and the type is not called.
        let d = fake_daemon(vec![shot_answer(), refused_answer("利用者が断りました。")]);
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Session {
            screen: Some(d.env.clone()),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        s.run_turn("/mock:screen-operate");
        assert_eq!(d.asked.lock().unwrap().len(), 2);
        let last = records(dir.path())
            .into_iter()
            .filter_map(|r| {
                r.pointer("/message/content/0")
                    .filter(|b| b["type"] == "tool_result")
                    .cloned()
            })
            .next_back()
            .unwrap();
        assert_eq!(last["is_error"], true);
        assert_eq!(last["content"][0]["text"], "利用者が断りました。");
        assert_eq!(said(dir.path()).pop().unwrap(), super::super::screen::REFUSED_TEXT);

        // Refusals that the scenario goes on after.
        let d = fake_daemon(vec![
            refused_answer("止まっています。"),
            refused_answer("人の操作を待っています。"),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Session {
            screen: Some(d.env.clone()),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        s.run_turn("/mock:screen-refused");
        assert_eq!(d.asked.lock().unwrap().len(), 2);
        assert!(said(dir.path()).pop().unwrap().starts_with("どちらも断られました"));

        // Without the screen tools: no call, and it says so.
        let dir = tempfile::tempdir().unwrap();
        session_in(dir.path(), None).run_turn("/mock:screen");
        assert!(
            said(dir.path())
                .pop()
                .unwrap()
                .contains("Gasho の画面の道具がありません")
        );
        assert!(results(dir.path()).last().unwrap().1);
    }

    // ---- HTML in a reply (the Beta feature reply-html) ----

    // 4rtofl/Gasho.Daemon#521, 17: the pages are written in the session's folder and handed over, and what gasho-daemon
    // gives for them stands alone on a line of the reply.
    #[test]
    fn the_html_scenarios_hand_pages_over_and_put_the_line_in_the_reply() {
        use super::super::screen::testing::{fake_daemon, refused_answer};
        let line = "[html:k3v9x0q27mwd]";
        let gave = json!({ "content": [{ "type": "text", "text": format!("写しました。\n\n{line}\n\nページ：") }] });
        for (id, path) in [
            ("html", "gasho-mock-html/explain"),
            ("html-plan", "gasho-mock-html/plan.html"),
            ("html-blocked", "gasho-mock-html/blocked.html"),
            ("html-making", "gasho-mock-html/making.html"),
            ("html-lost", "gasho-mock-html/lost.html"),
        ] {
            let d = fake_daemon(vec![gave.clone()]);
            let dir = tempfile::tempdir().unwrap();
            let s = Arc::new(Session {
                screen: Some(d.env.clone()),
                ..Arc::try_unwrap(session_at(dir.path(), None, dir.path().to_str().unwrap()))
                    .ok()
                    .unwrap()
            });
            s.run_turn(&format!("/mock:{id}"));
            let asked = d.asked.lock().unwrap().clone();
            assert_eq!(asked.len(), 1, "{id}");
            assert_eq!(
                (&asked[0]["tool"], &asked[0]["arguments"]["path"]),
                (&json!("html_show"), &json!(path))
            );
            assert!(Path::new(&s.cwd).join(path).exists(), "{id}");
            let last = said(dir.path()).pop().unwrap();
            assert!(last.lines().any(|l| l == line), "{id}: {last}");
        }

        let d = fake_daemon(vec![refused_answer("出せません。")]);
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Session {
            screen: Some(d.env.clone()),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        s.run_turn("/mock:html");
        assert_eq!(said(dir.path()).pop().unwrap(), super::super::screen::REFUSED_TEXT);

        // Not asked for by the app.
        let dir = tempfile::tempdir().unwrap();
        session_in(dir.path(), None).run_turn("/mock:html");
        let last = said(dir.path()).pop().unwrap();
        assert!(last.contains("HTML を置く道具がありません"), "{last}");
    }

    // 4rtofl/Gasho.Daemon#501
    #[test]
    fn the_orchestration_tools_go_to_the_control_socket_and_a_session_without_them_gives_nothing() {
        use super::super::orchestration::{NO_TOOLS_TEXT, testing};
        let d = testing::daemon();
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Session {
            screen: Some(d.env.clone()),
            ..Arc::try_unwrap(session_in(dir.path(), None)).ok().unwrap()
        });
        s.run_turn("/mock:orchestrate-ask");
        testing::check_turn(&d, &said(dir.path()).pop().unwrap());

        let dir = tempfile::tempdir().unwrap();
        session_in(dir.path(), None).run_turn("/mock:orchestrate-ask");
        assert_eq!(said(dir.path()).pop().unwrap(), NO_TOOLS_TEXT);
    }

    // 4rtofl/Gasho.Daemon#611, 10
    #[test]
    fn it_asks_whether_to_trust_a_folder_as_claude_code_does_and_goes_on_only_when_told_to() {
        let draw = |on_yes: bool| {
            let lines = trust_question("/s/mock-agents/untrusted/website", on_yes);
            crate::screen::trust_question(&lines.join("\n")).expect("the question of Claude Code")
        };
        let (no, yes) = (draw(false), draw(true));
        assert!(!no.on_yes && no.yes_below && yes.on_yes);
        assert!(no.warnings[0].contains("pre-approves 2 tool permissions"), "{no:?}");
        assert_eq!(no.warnings, yes.warnings);

        let told = |keys: &[u8]| {
            let mut drawn = 0;
            let trusted = is_told_to_trust("/w", &mut &keys[..], &mut |_| drawn += 1);
            (trusted, drawn)
        };
        // What gasho-daemon presses to trust it, and everything else.
        assert!(told(b"\x1b[B\r").0);
        for no in [&b"\r"[..], b"\x1b[B\x1b[A\r", b"\x03", b""] {
            assert!(!told(no).0, "{no:?}");
        }
        assert!(told(b"\x1b[B").1 > 1, "the cursor is drawn where it went");
    }

    // 4rtofl/Gasho.Daemon#611: only such a session gives work in another folder without the person's permission.
    #[test]
    fn a_step_puts_the_session_in_auto_mode() {
        let dir = tempfile::tempdir().unwrap();
        let s = session_in(dir.path(), None);
        s.run_turn("/mock:orchestrate-trust");
        let shown = screen_of(&s.ui.tui.lock().unwrap()).plain;
        assert_eq!(permission_mode_shown(&shown), Some("auto"));
    }
}
