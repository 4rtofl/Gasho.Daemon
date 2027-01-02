// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon's local control socket (control.ts): a Unix socket in its state folder (0600, so only the user who runs
// it), through which `gasho-daemon session …` and `gasho-daemon worktree …` start sessions, type into them, list and
// remove them, remove worktrees, `gasho-daemon account` adds and removes API connections, and `gasho-daemon update`
// updates it, without the Gasho server. One line of JSON per request, one line of JSON back,
// then the connection closes. What it does is what the same commands from the Gasho server do: nothing of its own.
// Naming a worktree is the exception: the Gasho server keeps the names, and the daemon asks it.
// Requests and answers are handled as JSON, in the form control.ts gives them.
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gasho_os::ipc::{LocalListener, LocalStream, MAX_PATH_BYTES};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::accept::{Accept, Acceptor};
use crate::terminal::BoxFuture;

pub const CONTROL_SOCKET: &str = "control.sock";

/// At most this much of a request is read (an input is at most MAX_INPUT characters).
const MAX_REQUEST: usize = 1024 * 1024;
/// How long a request may take by default.
pub const REQUEST_WAIT: Duration = Duration::from_secs(120);
/// How long a worktree.remove may take: its sessions end (some seconds each) and git removes the folder (up to 90 s).
const WORKTREE_REMOVE_WAIT: Duration = Duration::from_secs(180);

pub fn control_socket_of(state_dir: &Path) -> PathBuf {
    state_dir.join(CONTROL_SOCKET)
}

pub type Handler = Arc<dyn Fn(Value) -> BoxFuture<'static, Value> + Send + Sync>;

/// `{ ok: false, error }`.
pub fn failure(error: &str) -> Value {
    json!({ "ok": false, "error": error })
}

/// Listens on `file` and answers each request with `handle`. A socket left there by a daemon that ended is replaced;
/// one that still answers belongs to another gasho-daemon with the same state folder, and is left alone (then this
/// one has no control socket).
pub async fn start_control_server(file: &Path, handle: Handler) -> Result<(), String> {
    if file.as_os_str().len() > MAX_PATH_BYTES {
        return Err(format!(
            "the path of the control socket is too long: {}",
            file.display()
        ));
    }
    if LocalStream::connect(file).await.is_ok() {
        return Err(format!("another gasho-daemon answers on {}", file.display()));
    }
    let _ = std::fs::remove_file(file);
    let listener = LocalListener::bind(file).map_err(|e| e.to_string())?;
    gasho_os::fs::make_private(file).map_err(|e| e.to_string())?;
    tokio::spawn(serve_control(listener, handle));
    Ok(())
}

/// Answers each request that comes on `listener`.
async fn serve_control(listener: impl Accept<Stream = LocalStream>, handle: Handler) {
    let mut listener = Acceptor::new(listener, "the control socket");
    loop {
        let c = listener.next().await;
        let handle = handle.clone();
        tokio::spawn(serve(c, handle));
    }
}

async fn serve(c: LocalStream, handle: Handler) {
    let (read, mut write) = c.into_split();
    let mut reader = BufReader::new(read.take(MAX_REQUEST as u64 + 1));
    let mut line = Vec::new();
    let reply = match reader.read_until(b'\n', &mut line).await {
        Ok(_) if line.len() > MAX_REQUEST => failure("the request is too long"),
        Ok(_) if line.last() == Some(&b'\n') => {
            match serde_json::from_slice::<Value>(&line)
                .map_err(|e| e.to_string())
                .and_then(|v| parse_request(&v))
            {
                Ok(req) => handle(req).await,
                Err(e) => failure(&e),
            }
        }
        // Closed before a whole line.
        _ => return,
    };
    let _ = write.write_all(format!("{reply}\n").as_bytes()).await;
    let _ = write.shutdown().await;
}

/// What session.launch takes that a daemon before it would leave out, starting the session without it. daemon.status
/// names them, and `session launch` asks for it before it sends one.
pub const LAUNCH_OPTIONS: [&str; 9] = [
    "effort",
    "antigravity",
    "account",
    "qwen",
    "model",
    "noScreen",
    "tables",
    "g2rusl",
    // `model` for Codex, Antigravity and Qwen Code too ("model" alone: Claude Code only).
    "agentModel",
];

/// The agent an option names.
fn agent_of(value: Option<&str>) -> Result<Option<&str>, String> {
    match value {
        None | Some("claude") | Some("codex") | Some("antigravity") | Some("qwen") => Ok(value),
        Some(v) => Err(format!("unknown agent: {v} (claude, codex, antigravity or qwen)")),
    }
}

/// An effort level for `agent`: Claude Code's (Antigravity takes the same, Qwen Code also "none") are known here;
/// Codex's depend on its model, which it checks against.
fn effort_for(agent: Option<&str>, effort: &str) -> Result<(), String> {
    if effort.is_empty() {
        return Err("effort must not be empty".into());
    }
    if agent == Some("qwen") {
        if effort != "none" && effort.parse::<gasho_protocol::EffortLevel>().is_err() {
            return Err(format!(
                "unknown effort level for Qwen Code: {effort} (none, low, medium, high, xhigh or max)"
            ));
        }
        return Ok(());
    }
    if agent != Some("codex") && effort.parse::<gasho_protocol::EffortLevel>().is_err() {
        let name = if agent == Some("antigravity") {
            "Antigravity"
        } else {
            "Claude Code"
        };
        return Err(format!(
            "unknown effort level for {name}: {effort} (low, medium, high, xhigh or max)"
        ));
    }
    Ok(())
}

/// Checks a request's fields (it comes from another process), and keeps only those of its op.
pub fn parse_request(v: &Value) -> Result<Value, String> {
    let r = v.as_object().cloned().unwrap_or_default();
    let s = |k: &str, optional: bool| -> Result<Option<String>, String> {
        match r.get(k) {
            None if optional => Ok(None),
            Some(Value::String(x)) => Ok(Some(x.clone())),
            _ => Err(format!("{k} must be a string")),
        }
    };
    let flag = |k: &str| r.get(k) == Some(&Value::Bool(true));
    let mut out = Map::new();
    let mut put = |k: &str, v: Value| {
        out.insert(k.to_string(), v);
    };
    let op = r.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "session.launch" => {
            let cwd = s("cwd", false)?;
            let name = s("name", true)?;
            let agent = s("agent", true)?;
            agent_of(agent.as_deref())?;
            let effort = s("effort", true)?;
            if let Some(e) = &effort {
                effort_for(agent.as_deref(), e)?;
            }
            let model = s("model", true)?;
            // Claude Code checks its model itself; the launch checks one of the others against what the agent offers.
            if model.as_deref() == Some("") {
                return Err("model must not be empty".into());
            }
            let launched_by = s("launchedBy", true)?;
            let account = s("account", true)?;
            if account.as_deref() == Some("") {
                return Err("account must not be empty".into());
            }
            put("op", json!(op));
            put("cwd", json!(cwd));
            if let Some(n) = name {
                put("name", json!(n));
            }
            if flag("trust") {
                put("trust", json!(true));
            }
            if let Some(a) = agent {
                put("agent", json!(a));
            }
            if let Some(e) = effort {
                put("effort", json!(e));
            }
            if let Some(m) = model {
                put("model", json!(m));
            }
            if flag("chrome") {
                put("chrome", json!(true));
            }
            if flag("noScreen") {
                put("noScreen", json!(true));
            }
            if flag("tables") {
                put("tables", json!(true));
            }
            if flag("g2rusl") {
                put("g2rusl", json!(true));
            }
            if let Some(l) = launched_by.filter(|l| !l.is_empty()) {
                put("launchedBy", json!(l));
            }
            if let Some(a) = account {
                put("account", json!(a));
            }
        }
        "session.fork" => {
            let session_id = s("sessionId", false)?;
            let name = s("name", true)?;
            put("op", json!(op));
            put("sessionId", json!(session_id));
            if let Some(n) = name {
                put("name", json!(n));
            }
            if flag("chrome") {
                put("chrome", json!(true));
            }
        }
        "session.input" => {
            let session_id = s("sessionId", false)?;
            let text = s("text", false)?;
            put("op", json!(op));
            put("sessionId", json!(session_id));
            put("text", json!(text));
        }
        "session.rename" => {
            let session_id = s("sessionId", false)?;
            let name = s("name", false)?;
            put("op", json!(op));
            put("sessionId", json!(session_id));
            put("name", json!(name));
        }
        "session.wait" => {
            let session_id = s("sessionId", false)?;
            let waits_for = s("for", false)?;
            let then = s("then", false)?;
            put("op", json!(op));
            put("sessionId", json!(session_id));
            put("for", json!(waits_for));
            put("then", json!(then));
        }
        "session.answer" => {
            let session_id = s("sessionId", false)?;
            let id = s("id", true)?;
            let answers = match r.get("answers") {
                None => None,
                Some(Value::Array(a)) if !a.is_empty() && a.iter().all(Value::is_string) => Some(a),
                _ => return Err("answers must be a list of strings, one for each question".into()),
            };
            put("op", json!(op));
            put("sessionId", json!(session_id));
            if let Some(id) = id {
                put("id", json!(id));
            }
            if let Some(a) = answers {
                put("answers", json!(a));
            }
        }
        "session.list" => {
            put("op", json!(op));
            // After a refresh that has what the caller has just changed; an older daemon drops it and always waits.
            if flag("fresh") {
                put("fresh", json!(true));
            }
        }
        "session.remove" => {
            let session_id = s("sessionId", false)?;
            put("op", json!(op));
            put("sessionId", json!(session_id));
        }
        "schedule.create" => {
            let session_id = s("sessionId", false)?;
            let text = s("text", false)?;
            let Some(send_at) = r.get("sendAt").and_then(Value::as_i64) else {
                return Err("sendAt must be a whole number (ms since the epoch)".into());
            };
            put("op", json!(op));
            put("sessionId", json!(session_id));
            put("text", json!(text));
            put("sendAt", json!(send_at));
        }
        "schedule.list" => put("op", json!(op)),
        "schedule.cancel" => {
            let id = s("id", false)?;
            put("op", json!(op));
            put("id", json!(id));
        }
        "worktree.remove" => {
            let path = s("path", false)?;
            put("op", json!(op));
            put("path", json!(path));
            if flag("force") {
                put("force", json!(true));
            }
        }
        "daemon.status" | "direct.enable" | "direct.disable" | "direct.status" => put("op", json!(op)),
        // A call of a screen tool (`gasho-daemon mcp`): it only calls; no op here makes a grant or sets a policy.
        op @ (crate::senju::tools::CALL_OP | crate::orchestration::CALL_OP) => {
            return crate::daemon::screen::parse_call(op, &r);
        }
        "daemon.update" => {
            let version = s("version", false)?;
            put("op", json!(op));
            put("version", json!(version));
        }
        "worktree.name" => {
            let path = s("path", false)?;
            let name = s("name", true)?;
            put("op", json!(op));
            put("path", json!(path));
            if let Some(n) = name {
                put("name", json!(n));
            }
        }
        "account.list" => put("op", json!(op)),
        "account.add-api" => {
            put("op", json!(op));
            for k in ["name", "url", "model", "key"] {
                put(k, json!(s(k, false)?));
            }
            match r.get("contextTokens") {
                None => {}
                Some(n) if n.as_u64().is_some() => put("contextTokens", n.clone()),
                Some(_) => return Err("contextTokens must be a whole number".into()),
            }
        }
        "account.remove" => {
            let id = s("id", false)?;
            put("op", json!(op));
            put("id", json!(id));
        }
        "automation.list" => put("op", json!(op)),
        "automation.add" | "automation.update" => {
            let id = s("id", op == "automation.add")?;
            let Some(a) = r.get("automation").filter(|a| a.is_object()) else {
                return Err("automation must be an object".into());
            };
            put("op", json!(op));
            if let Some(id) = id {
                put("id", json!(id));
            }
            put("automation", a.clone());
        }
        "automation.set" => {
            let id = s("id", false)?;
            let Some(enabled) = r.get("enabled").and_then(Value::as_bool) else {
                return Err("enabled must be true or false".into());
            };
            put("op", json!(op));
            put("id", json!(id));
            put("enabled", json!(enabled));
        }
        "automation.remove" => {
            let id = s("id", false)?;
            put("op", json!(op));
            put("id", json!(id));
        }
        "automation.runs" => {
            let id = s("id", true)?;
            put("op", json!(op));
            if let Some(id) = id {
                put("id", json!(id));
            }
            match r.get("limit") {
                None => {}
                Some(l) if l.as_u64().is_some() => put("limit", l.clone()),
                Some(_) => return Err("limit must be a whole number".into()),
            }
        }
        _ => {
            let shown = match r.get("op") {
                Some(Value::String(o)) => o.clone(),
                None => "undefined".into(),
                Some(o) => o.to_string(),
            };
            return Err(format!("unknown op: {shown}"));
        }
    }
    Ok(Value::Object(out))
}

/// The daemon is not running (or is a version without the control socket).
fn not_running(file: &Path) -> String {
    format!(
        "gasho-daemon is not running: nothing answers on {}.\nStart it (gasho-daemon run, or gasho-daemon service install to keep it running). If it runs, it may be a version without the control socket: update it from Gasho, or use the state folder it runs with (GASHO_DAEMON_CONFIG).",
        file.display()
    )
}

/// Sends one request to the daemon's control socket and returns its answer.
pub async fn control_request(file: &Path, req: &Value, timeout: Duration) -> Result<Value, String> {
    let go = async {
        let mut c = LocalStream::connect(file).await.map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => not_running(file),
            _ => e.to_string(),
        })?;
        c.write_all(format!("{req}\n").as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(c);
        let mut line = String::new();
        reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
        if !line.ends_with('\n') {
            return Err(format!(
                "gasho-daemon closed the connection on {} without an answer",
                file.display()
            ));
        }
        serde_json::from_str(&line).map_err(|_| format!("a bad answer from {}", file.display()))
    };
    tokio::time::timeout(timeout, go)
        .await
        .map_err(|_| format!("gasho-daemon did not answer on {} in time", file.display()))?
}

pub const SESSION_USAGE: &str = "  session launch --cwd DIR [--name NAME] [--agent claude|codex|antigravity|qwen] [--effort LEVEL] [--model MODEL] [--account ID] [--trust] [--chrome] [--no-screen] [--tables] [--g2rusl] [--prompt TEXT | --prompt-file FILE | --prompt -]
                                                   start a session in DIR (as Gasho does) and wait for it; with a
                                                   prompt, type it in. Prints {sessionId, name, cwd, terminal} as JSON:
                                                   \"name\" is the name Claude Code lists it under (ListAgents). With
                                                   --name, the session is renamed to NAME first; without it, Gasho names
                                                   it after its first message later, so its name changes then.
                                                   --trust answers Claude Code's \"trust this folder?\" with yes.
                                                   --agent codex starts Codex instead of Claude Code (it has no terminal),
                                                   --agent antigravity Antigravity CLI (agy acp; no terminal either),
                                                   --agent qwen Qwen Code (qwen --acp).
                                                   --effort starts it with that effort level, in place of the default
                                                   chosen in Gasho: Claude Code takes low, medium, high, xhigh or max,
                                                   Codex those its model offers, Antigravity the same as Claude Code (the
                                                   nearest thinking level its model has), Qwen Code the same or none
                                                   (thinking off). Any other level is an error, and
                                                   nothing starts (nor with a gasho-daemon too old to know --effort).
                                                   --model starts it with that model, in place of the default chosen in
                                                   Gasho: for Claude Code an alias such as sonnet, or a model's name such
                                                   as claude-sonnet-5-5 (claude --model); for Codex, Antigravity and Qwen
                                                   Code the id of a model the agent offers here (with the account it
                                                   starts with). With a model the agent does not offer, or a gasho-daemon
                                                   too old to know it, nothing starts.
                                                   --chrome starts it with Claude in Chrome (claude --chrome): it can
                                                   drive the person's Chrome (on this machine, or on another computer
                                                   whose Claude extension is signed in to the same account)
                                                   --account starts Claude Code with that saved account (its id, as
                                                   Gasho's account list has it: \"home\" or a UUID) in place of the
                                                   default
                                                   --no-screen starts it without the screen tools, which a session
                                                   is otherwise given while Gasho has a Senju (also when it is woken,
                                                   opened again or forked)
                                                   --tables gives it the tables of a reply (data-table, and the rule
                                                   to write a table with it), as a session started from Gasho Canary
                                                   is given them; a session started from one that has them has them
                                                   too (also when it is woken, opened again or forked)
                                                   --g2rusl gives it the interactive cards of a reply (g2_guide and
                                                   g2_check, and the rule to place a card with them), and is kept and
                                                   passed on as --tables is
  session fork <NAME|ID> [--name NAME] [--chrome] [--prompt TEXT | --prompt-file FILE | --prompt -]
                                                   copy a session Gasho started, with its conversation so far, into a
                                                   new one in the same folder (as Gasho's fork does), and wait for it;
                                                   with a prompt, type it in. --chrome gives the copy Claude in Chrome
                                                   (a fork of a session that has it has it anyway). Prints {sessionId,
                                                   name, cwd, terminal, forkOf} as JSON
  session send <NAME|ID> (--text TEXT | --file FILE | -) [--at TIME]
                                                   type a message into a session Gasho started (while it works, a
                                                   command such as /compact waits until it has ended). One that starts
                                                   with ! goes to the agent as a message, not to the shell; so does
                                                   the prompt of session launch and session fork.
                                                   --at keeps it and types it at TIME instead (2026-12-18T09:00+09:00;
                                                   without the offset, in this machine's time zone), also with no
                                                   screen open.
                                                   Prints {sessionId, name, scheduledId, sendAt} as JSON then
  session scheduled [--json]                       list the messages kept to send at a time, and those that could not
                                                   be sent (failed, with why)
  session unschedule <ID>                          take back a message kept to send at a time (its id, as session
                                                   scheduled lists it), or a failed one from the list
  session answer <NAME|ID> [--id ID] [--answer TEXT]...
                                                   print the question Claude asks in a session Gasho started, as JSON:
                                                   {sessionId, name, id, questions: [{question, header, options:
                                                   [{label, description}], multiSelect}]}. With --answer, answer it:
                                                   once for each of its questions, in their order, by an option's label
                                                   or in words of one's own (for a multiSelect question, its labels
                                                   joined with \", \"). --id: only while it is still that question.
                                                   Neither a permission nor a plan to approve is answered (an error),
                                                   nor a session of another agent (session list --json has what it
                                                   asks)
  session wait --for TEXT --then TEXT              said by a session's agent as it ends a turn to go on later by itself:
                                                   what it waits for, and what it does then. Gasho's screen shows the
                                                   turn as still at work until the session's next turn starts. Not for a
                                                   turn that ends the work. Run from the session (its
                                                   CLAUDE_CODE_SESSION_ID or CODEX_THREAD_ID names it)
  session list [--json]                            list the sessions Gasho started, with their agents; \"(folder
                                                   missing)\" (cwdMissing in JSON) marks one whose folder is gone, and
                                                   \"(question)\", \"(permission)\" or \"(plan)\" one that waits for
                                                   the person's answer, of any agent. In JSON, asks has what it asks:
                                                   [{kind, summary, questions, toolName}] (questions as session answer
                                                   prints them, when kind is question; toolName when it is not)
  session remove <NAME|ID>                         end a session Gasho started and take it away from Gasho (its
                                                   conversation is kept); also one whose folder is gone. Prints
                                                   {sessionId, name, cwd} as JSON";

pub const WORKTREE_USAGE: &str = "  worktree remove <DIR> [--force]                  remove a worktree with the sessions in it, as Gasho's screen does:
                                                   its sessions end first; with uncommitted changes or commits no remote
                                                   has, nothing is removed (unless --force). The branch is kept. Prints
                                                   {path, branch, ended: [{sessionId, name}]} as JSON
  worktree name <DIR> (<NAME> | --clear)           give the worktree DIR is in a name, which Gasho's sidebar shows in
                                                   place of its branch (quote a name with spaces or \"#\"), or take it away
                                                   (--clear). The Gasho server keeps the names, so the daemon must be
                                                   connected to it. Prints {path, name} as JSON";

/// Sends a request to the daemon and gives its answer.
pub type Request<'a> = Box<dyn Fn(Value) -> BoxFuture<'a, Result<Value, String>> + 'a>;
/// Reads a text: a file's, or standard input's.
pub type ReadText<'a> = Box<dyn Fn(&str) -> Result<String, String> + 'a>;
/// Sends a request to the daemon, waiting for its answer as long as given.
pub type WaitedRequest<'a> = Box<dyn Fn(Value, Duration) -> BoxFuture<'a, Result<Value, String>> + 'a>;

/// What `gasho-daemon session` needs: a way to send a request to the daemon, to read the text, and to print.
pub struct SessionCliIo<'a> {
    pub request: Request<'a>,
    pub read_file: ReadText<'a>,
    pub read_stdin: ReadText<'a>,
    pub out: Box<dyn Fn(&str) + 'a>,
    /// Says what happens meanwhile (stderr).
    pub note: Box<dyn Fn(&str) + 'a>,
    pub sleep: Box<dyn Fn(Duration) -> BoxFuture<'a, ()> + 'a>,
    /// The session that runs the command (caller_session_id): a launch remembers it as the parent.
    pub caller_session_id: Option<String>,
    /// How long a launch with a name waits for Claude Code to list the session under it.
    pub rename_wait: Duration,
    pub poll: Duration,
}

/// What `gasho-daemon session wait` asks of the daemon for the session `session_id` (also the mock of Claude Code's,
/// which runs it as Claude Code would; mock_agents/claude.rs).
pub fn wait_request(session_id: &str, waits_for: &str, then: &str) -> Value {
    json!({ "op": "session.wait", "sessionId": session_id, "for": waits_for, "then": then })
}

/// The session that runs a command, from its environment (`var`): Claude Code's (CLAUDE_CODE_SESSION_ID), or the
/// thread of Codex's (CODEX_THREAD_ID, which Codex gives the commands it runs).
pub fn caller_session_id(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID"]
        .into_iter()
        .find_map(|k| var(k).filter(|v| !v.is_empty()))
}

fn text_field<'v>(v: &'v Value, k: &str) -> Option<&'v str> {
    v.get(k).and_then(Value::as_str)
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// An option's value: the word after it. One that starts with "--" (other than "-") is the next option, not a value.
fn opt<'s>(args: &'s [String], name: &str) -> Result<Option<&'s str>, String> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    match args.get(i + 1) {
        Some(v) if !v.starts_with("--") || v == "-" => Ok(Some(v)),
        _ => Err(format!("{name} needs a value")),
    }
}

/// The options of `session answer`: the question's id (--id), and the answers (--answer, once for each question). Any
/// other word is refused: left out, the answer meant would be lost without a word.
fn answer_options(args: &[String]) -> Result<(Option<&str>, Vec<&str>), String> {
    let (mut id, mut answers) = (None, Vec::new());
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        if a != "--id" && a != "--answer" {
            return Err(format!(
                "session answer does not take {a} (--id ID, and --answer TEXT once for each question)"
            ));
        }
        let value = rest
            .next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| format!("{a} needs a value"))?;
        if a == "--answer" {
            answers.push(value.as_str());
        } else {
            id = Some(value.as_str());
        }
    }
    Ok((id, answers))
}

/// The text given as TEXT, as a file, or as "-" (standard input); None when none is given.
fn text_of(
    value: Option<&str>,
    file: Option<&str>,
    io: &SessionCliIo<'_>,
    flag: &str,
    dash: bool,
) -> Result<Option<String>, String> {
    let given = [value.is_some(), file.is_some(), dash].iter().filter(|g| **g).count();
    if given > 1 {
        return Err(format!("give the text only once ({flag}, a file, or -)"));
    }
    if value == Some("-") || dash {
        return (io.read_stdin)("-").map(Some);
    }
    if let Some(f) = file {
        return (io.read_file)(f).map(Some);
    }
    Ok(value.map(String::from))
}

/// The session `target` names: its id, the name Claude Code lists, or its name in Gasho.
pub fn pick<'v>(sessions: &'v [Value], target: &str) -> Result<&'v Value, String> {
    let by_id = sessions
        .iter()
        .find(|s| text_field(s, "sessionId") == Some(target))
        .or_else(|| {
            sessions.iter().find(|s| {
                s.get("previousSessionIds")
                    .and_then(Value::as_array)
                    .is_some_and(|p| p.iter().any(|x| x.as_str() == Some(target)))
            })
        });
    if let Some(s) = by_id {
        return Ok(s);
    }
    let named: Vec<&Value> = sessions
        .iter()
        .filter(|s| text_field(s, "name") == Some(target) || text_field(s, "gashoName") == Some(target))
        .collect();
    match named.len() {
        1 => Ok(named[0]),
        0 => Err(format!(
            "no session started by Gasho is named \"{target}\" (gasho-daemon session list shows them)"
        )),
        n => Err(format!(
            "{n} sessions are named \"{target}\"; give its id (gasho-daemon session list)"
        )),
    }
}

/// The session `target` names, when a list that may be out of date (a session.list without `fresh`) tells it for sure:
/// by its id, or by a name that only one session has and that is the one Claude Code lists (one with a gashoName is
/// still to show the name it was given). A list that has a name another session had just before could otherwise have
/// a message sent to, or a session removed, that was not meant.
pub fn picked_for_sure<'v>(sessions: &'v [Value], target: &str) -> Option<&'v Value> {
    let s = pick(sessions, target).ok()?;
    let by_id = text_field(s, "sessionId") == Some(target)
        || s.get("previousSessionIds")
            .and_then(Value::as_array)
            .is_some_and(|p| p.iter().any(|x| x.as_str() == Some(target)));
    (by_id || s.get("gashoName").is_none()).then_some(s)
}

/// The session `target` names (pick): in the list as it is, and when that does not tell it for sure (picked_for_sure),
/// in one read again after a refresh (`fresh`).
async fn target_session<F, Fut>(list: F, target: &str) -> Result<Value, String>
where
    F: Fn(bool) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<Value>, String>>,
{
    let sessions = list(false).await?;
    if let Some(s) = picked_for_sure(&sessions, target) {
        return Ok(s.clone());
    }
    let sessions = list(true).await?;
    pick(&sessions, target).cloned()
}

/// Runs `gasho-daemon session <args>`. Fails (with a message to show) on failure.
pub async fn session_command(args: &[String], io: &SessionCliIo<'_>) -> Result<(), String> {
    let call = |req: Value| async move {
        let op = text_field(&req, "op").unwrap_or("").to_string();
        let r = (io.request)(req).await?;
        if r.get("ok") != Some(&Value::Bool(true)) {
            return Err(text_field(&r, "error").map_or_else(|| format!("{op} failed"), String::from));
        }
        Ok::<Value, String>(r)
    };
    // `fresh`: after a refresh that has what was just changed; else as the daemon has the sessions now.
    let list_of = |fresh: bool| {
        let call = &call;
        async move {
            let mut req = json!({ "op": "session.list" });
            if fresh {
                req["fresh"] = json!(true);
            }
            let r = call(req).await?;
            Ok::<Vec<Value>, String>(r.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default())
        }
    };
    let list = || list_of(false);
    let find = |sessions: Vec<Value>, id: &str| sessions.into_iter().find(|s| text_field(s, "sessionId") == Some(id));
    let target_of = |what: &str| -> Result<String, String> {
        match args.get(1) {
            Some(t) if !t.starts_with("--") && t != "-" => Ok(t.clone()),
            _ => Err(format!("session {what} needs the session's name or id")),
        }
    };
    let mut output = Map::new();
    match args.first().map(String::as_str) {
        Some("launch") => {
            let cwd = opt(args, "--cwd")?.ok_or("session launch needs --cwd DIR")?;
            let name = opt(args, "--name")?.map(str::trim).filter(|n| !n.is_empty());
            let agent = agent_of(opt(args, "--agent")?)?;
            let effort = opt(args, "--effort")?;
            let model = opt(args, "--model")?;
            let account = opt(args, "--account")?;
            let no_screen = args.iter().any(|a| a == "--no-screen");
            let tables = args.iter().any(|a| a == "--tables");
            let g2rusl = args.iter().any(|a| a == "--g2rusl");
            let prompt = text_of(
                opt(args, "--prompt")?,
                opt(args, "--prompt-file")?,
                io,
                "--prompt",
                false,
            )?;
            // A daemon that does not know an option leaves it out of the request and starts the session anyway: one
            // that does not know Antigravity would start Claude Code.
            let other = agent.filter(|a| *a != "claude");
            let agent_model = format!("--model with --agent {}", other.unwrap_or_default());
            let needed: Vec<(&str, &str)> = [
                (effort.is_some(), "effort", "--effort"),
                (model.is_some(), "model", "--model"),
                (model.is_some() && other.is_some(), "agentModel", &agent_model),
                (agent == Some("antigravity"), "antigravity", "--agent antigravity"),
                (agent == Some("qwen"), "qwen", "--agent qwen"),
                (account.is_some(), "account", "--account"),
                (no_screen, "noScreen", "--no-screen"),
                (tables, "tables", "--tables"),
                (g2rusl, "g2rusl", "--g2rusl"),
            ]
            .into_iter()
            .filter_map(|(asked, option, flag)| asked.then_some((option, flag)))
            .collect();
            if let Some((_, first)) = needed.first() {
                let status = call(json!({ "op": "daemon.status" })).await.map_err(|e| {
                    format!("cannot tell whether gasho-daemon knows {first}, so nothing was started: {e}")
                })?;
                let known = |option: &str| {
                    status
                        .get("launchOptions")
                        .and_then(Value::as_array)
                        .is_some_and(|o| o.iter().any(|x| x == option))
                };
                if let Some((_, flag)) = needed.iter().find(|(option, _)| !known(option)) {
                    return Err(format!(
                        "gasho-daemon {} does not know {flag} and would start the session without it, so nothing was started. Update it (gasho-daemon update), then launch again.",
                        text_field(&status, "version").unwrap_or("(an older version)")
                    ));
                }
            }
            let mut req = Map::new();
            req.insert("op".into(), json!("session.launch"));
            req.insert("cwd".into(), json!(crate::util::resolve(Path::new(cwd))));
            if let Some(n) = name {
                req.insert("name".into(), json!(n));
            }
            if args.iter().any(|a| a == "--trust") {
                req.insert("trust".into(), json!(true));
            }
            if let Some(a) = agent {
                req.insert("agent".into(), json!(a));
            }
            if let Some(e) = effort {
                req.insert("effort".into(), json!(e));
            }
            if let Some(m) = model {
                req.insert("model".into(), json!(m));
            }
            if args.iter().any(|a| a == "--chrome") {
                req.insert("chrome".into(), json!(true));
            }
            if no_screen {
                req.insert("noScreen".into(), json!(true));
            }
            if tables {
                req.insert("tables".into(), json!(true));
            }
            if g2rusl {
                req.insert("g2rusl".into(), json!(true));
            }
            if let Some(a) = account {
                req.insert("account".into(), json!(a));
            }
            if let Some(c) = &io.caller_session_id {
                req.insert("launchedBy".into(), json!(c));
            }
            let launched = call(Value::Object(req)).await?;
            let session_id = text_field(&launched, "sessionId")
                .ok_or("gasho-daemon started no session")?
                .to_string();
            let mut warnings: Vec<String> = text_field(&launched, "warning").map(String::from).into_iter().collect();
            let mut session = find(list().await?, &session_id);
            if let Some(name) = name
                && session.as_ref().and_then(|s| text_field(s, "name")) != Some(name)
            {
                // Claude Code lists a new session under a name of its own (the folder's), not the one given: /rename
                // gives it that name, in Claude Code and its Remote Control session, as a rename from Gasho does.
                call(json!({ "op": "session.rename", "sessionId": session_id, "name": name })).await?;
                (io.note)(&format!("renaming the session to \"{name}\""));
                let until = tokio::time::Instant::now() + io.rename_wait;
                while tokio::time::Instant::now() < until {
                    session = find(list().await?, &session_id);
                    if session.as_ref().and_then(|s| text_field(s, "name")) == Some(name) {
                        break;
                    }
                    (io.sleep)(io.poll).await;
                }
                let shown = session.as_ref().and_then(|s| text_field(s, "name"));
                if shown != Some(name) {
                    warnings.push(format!(
                        "Claude Code does not list the session as \"{name}\" yet; it still shows \"{}\"",
                        shown.unwrap_or("?")
                    ));
                }
            }
            let session = session
                .ok_or_else(|| format!("the session {session_id} started, but gasho-daemon no longer lists it"))?;
            if let Some(prompt) = prompt {
                let sent = call(json!({ "op": "session.input", "sessionId": session_id, "text": prompt })).await?;
                warnings.extend(text_field(&sent, "warning").map(String::from));
            }
            output.insert("sessionId".into(), json!(session_id));
            output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
            output.insert("cwd".into(), session.get("cwd").cloned().unwrap_or(Value::Null));
            if let Some(a) = text_field(&session, "agent").filter(|a| *a != "claude") {
                output.insert("agent".into(), json!(a));
            }
            for k in ["terminal", "launchedBy"] {
                if let Some(v) = text_field(&session, k).filter(|v| !v.is_empty()) {
                    output.insert(k.into(), json!(v));
                }
            }
            if session.get("chrome") == Some(&Value::Bool(true)) {
                output.insert("chrome".into(), json!(true));
            }
            // In control.ts's order: terminal, chrome, launchedBy.
            if let Some(l) = output.shift_remove("launchedBy") {
                output.insert("launchedBy".into(), l);
            }
            if !warnings.is_empty() {
                output.insert("warning".into(), json!(warnings.join(" ")));
            }
        }
        Some("fork") => {
            let target = target_of("fork")?;
            let name = opt(args, "--name")?.map(str::trim).filter(|n| !n.is_empty());
            let prompt = text_of(
                opt(args, "--prompt")?,
                opt(args, "--prompt-file")?,
                io,
                "--prompt",
                false,
            )?;
            let source = target_session(&list_of, &target).await?;
            let source_id = text_field(&source, "sessionId").unwrap_or("").to_string();
            let mut req = Map::new();
            req.insert("op".into(), json!("session.fork"));
            req.insert("sessionId".into(), json!(source_id));
            if let Some(n) = name {
                req.insert("name".into(), json!(n));
            }
            if args.iter().any(|a| a == "--chrome") {
                req.insert("chrome".into(), json!(true));
            }
            let forked = call(Value::Object(req)).await?;
            let session_id = text_field(&forked, "sessionId")
                .ok_or("gasho-daemon forked no session")?
                .to_string();
            let mut warnings: Vec<String> = text_field(&forked, "warning").map(String::from).into_iter().collect();
            // The daemon renames the copy with /rename; until Claude Code shows that, it lists the copy under the
            // source's name.
            let mut session = find(list().await?, &session_id);
            let until = tokio::time::Instant::now() + io.rename_wait;
            while session.as_ref().is_some_and(|s| s.get("gashoName").is_some()) && tokio::time::Instant::now() < until
            {
                (io.sleep)(io.poll).await;
                session = find(list().await?, &session_id);
            }
            let session =
                session.ok_or_else(|| format!("the copy {session_id} started, but gasho-daemon no longer lists it"))?;
            if let Some(g) = text_field(&session, "gashoName") {
                warnings.push(format!(
                    "Claude Code does not list the copy as \"{g}\" yet; it still shows \"{}\"",
                    text_field(&session, "name").unwrap_or("")
                ));
            }
            if let Some(prompt) = prompt {
                let sent = call(json!({ "op": "session.input", "sessionId": session_id, "text": prompt })).await?;
                warnings.extend(text_field(&sent, "warning").map(String::from));
            }
            output.insert("sessionId".into(), json!(session_id));
            output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
            output.insert("cwd".into(), session.get("cwd").cloned().unwrap_or(Value::Null));
            if let Some(t) = text_field(&session, "terminal").filter(|t| !t.is_empty()) {
                output.insert("terminal".into(), json!(t));
            }
            if session.get("chrome") == Some(&Value::Bool(true)) {
                output.insert("chrome".into(), json!(true));
            }
            output.insert("forkOf".into(), json!(source_id));
            if !warnings.is_empty() {
                output.insert("warning".into(), json!(warnings.join(" ")));
            }
        }
        Some("send") => {
            let target = target_of("send")?;
            let dash = args[2..].iter().any(|a| a == "-");
            let text = text_of(opt(args, "--text")?, opt(args, "--file")?, io, "--text", dash)?
                .ok_or("session send needs --text TEXT, --file FILE or - (standard input)")?;
            let at = opt(args, "--at")?
                .map(|at| {
                    crate::js::date_parse(at).ok_or_else(|| {
                        format!("--at {at} is not a time: write it as 2026-12-18T09:00+09:00, or without the offset in this machine's time zone")
                    })
                })
                .transpose()?;
            let session = target_session(&list_of, &target).await?;
            let id = text_field(&session, "sessionId").unwrap_or("");
            if let Some(at) = at {
                let kept =
                    call(json!({ "op": "schedule.create", "sessionId": id, "text": text, "sendAt": at })).await?;
                output.insert("sessionId".into(), json!(id));
                output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
                output.insert(
                    "scheduledId".into(),
                    kept.get("scheduledId").cloned().unwrap_or(Value::Null),
                );
                output.insert("sendAt".into(), json!(crate::util::iso_time(at)));
                (io.out)(&pretty(&Value::Object(output)));
                return Ok(());
            }
            let sent = call(json!({ "op": "session.input", "sessionId": id, "text": text })).await?;
            output.insert("sessionId".into(), json!(id));
            output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
            output.insert("queued".into(), json!(sent.get("queued") == Some(&Value::Bool(true))));
            if let Some(w) = text_field(&sent, "warning") {
                output.insert("warning".into(), json!(w));
            }
        }
        Some("answer") => {
            let target = target_of("answer")?;
            let (id, answers) = answer_options(&args[2..])?;
            let session = target_session(&list_of, &target).await?;
            let session_id = text_field(&session, "sessionId").unwrap_or("");
            let mut req = json!({ "op": "session.answer", "sessionId": session_id });
            if let Some(id) = id {
                req["id"] = json!(id);
            }
            if !answers.is_empty() {
                req["answers"] = json!(answers);
            }
            let r = call(req).await?;
            output.insert("sessionId".into(), json!(session_id));
            output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
            output.insert("id".into(), r.get("id").cloned().unwrap_or(Value::Null));
            if answers.is_empty() {
                output.insert("questions".into(), r.get("questions").cloned().unwrap_or(Value::Null));
            } else {
                output.insert("answered".into(), json!(true));
            }
        }
        Some("wait") => {
            let session_id = io
                .caller_session_id
                .as_deref()
                .ok_or("session wait is run by a session's agent: neither CLAUDE_CODE_SESSION_ID nor CODEX_THREAD_ID names one")?;
            let waits_for = opt(args, "--for")?.ok_or("session wait needs --for TEXT")?;
            let then = opt(args, "--then")?.ok_or("session wait needs --then TEXT")?;
            call(wait_request(session_id, waits_for, then)).await?;
            output.insert("sessionId".into(), json!(session_id));
            output.insert("for".into(), json!(waits_for));
            output.insert("then".into(), json!(then));
        }
        Some("list") => {
            let sessions = list().await?;
            if args.iter().any(|a| a == "--json") {
                (io.out)(&pretty(&Value::Array(sessions)));
                return Ok(());
            }
            if sessions.is_empty() {
                (io.out)("no sessions started by Gasho are running");
            }
            for s in &sessions {
                let mut cols: Vec<&str> = ["name", "status", "cwd", "sessionId", "agent"]
                    .iter()
                    .map(|k| text_field(s, k).unwrap_or(""))
                    .collect();
                if s.get("cwdMissing") == Some(&Value::Bool(true)) {
                    cols.push("(folder missing)");
                }
                let asks = s.get("asks").and_then(Value::as_array).into_iter().flatten();
                let mut kinds: Vec<&str> = asks.filter_map(|a| text_field(a, "kind")).collect();
                kinds.sort_unstable();
                kinds.dedup();
                let mark = format!("({})", kinds.join(", "));
                if !kinds.is_empty() {
                    cols.push(&mark);
                }
                (io.out)(&cols.join("\t"));
            }
            return Ok(());
        }
        Some("scheduled") => {
            let r = call(json!({ "op": "schedule.list" })).await?;
            let messages = r.get("messages").cloned().unwrap_or(json!([]));
            if args.iter().any(|a| a == "--json") {
                (io.out)(&pretty(&messages));
                return Ok(());
            }
            let messages = messages.as_array().cloned().unwrap_or_default();
            if messages.is_empty() {
                (io.out)("no messages are kept to send at a time");
            }
            for m in &messages {
                let at = m.get("sendAt").and_then(Value::as_i64).map(crate::util::iso_time);
                let text: String = text_field(m, "text").unwrap_or("").chars().take(40).collect();
                let text = text.replace('\n', " ");
                let cols = [
                    text_field(m, "id").unwrap_or(""),
                    text_field(m, "state").unwrap_or(""),
                    at.as_deref().unwrap_or(""),
                    text_field(m, "sessionId").unwrap_or(""),
                    text.as_str(),
                    text_field(m, "error").unwrap_or(""),
                ];
                (io.out)(cols.join("\t").trim_end());
            }
            return Ok(());
        }
        Some("unschedule") => {
            let id = match args.get(1) {
                Some(t) if !t.starts_with("--") => t.clone(),
                _ => {
                    return Err("session unschedule needs the id of the message (session scheduled lists them)".into());
                }
            };
            call(json!({ "op": "schedule.cancel", "id": id })).await?;
            output.insert("id".into(), json!(id));
        }
        Some("remove") => {
            let target = match args.get(1) {
                Some(t) if !t.starts_with("--") => t.clone(),
                _ => return Err("session remove needs the session's name or id".into()),
            };
            let session = target_session(&list_of, &target).await?;
            let id = text_field(&session, "sessionId").unwrap_or("");
            call(json!({ "op": "session.remove", "sessionId": id })).await?;
            output.insert("sessionId".into(), json!(id));
            output.insert("name".into(), session.get("name").cloned().unwrap_or(Value::Null));
            output.insert("cwd".into(), session.get("cwd").cloned().unwrap_or(Value::Null));
        }
        _ => return Err(format!("usage: gasho-daemon\n{SESSION_USAGE}")),
    }
    (io.out)(&pretty(&Value::Object(output)));
    Ok(())
}

/// What `gasho-daemon worktree` needs: a way to send a request to the daemon (and how long to wait for its answer),
/// and to print.
pub struct WorktreeCliIo<'a> {
    pub request: WaitedRequest<'a>,
    pub out: Box<dyn Fn(&str) + 'a>,
    /// Resolves a relative path (against the current folder).
    pub resolve: Box<dyn Fn(&str) -> String + 'a>,
}

/// Runs `gasho-daemon worktree <args>`. Fails (with a message to show) on failure.
pub async fn worktree_command(args: &[String], io: &WorktreeCliIo<'_>) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("name") {
        return name_command(&args[1..], io).await;
    }
    if args.first().map(String::as_str) != Some("remove") {
        return Err(format!("usage: gasho-daemon\n{WORKTREE_USAGE}"));
    }
    let rest = &args[1..];
    let unknown: Vec<&str> = rest
        .iter()
        .filter(|a| a.starts_with("--") && *a != "--force")
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(format!("worktree remove does not take {}", unknown.join(" ")));
    }
    let dirs: Vec<&String> = rest.iter().filter(|a| !a.starts_with("--")).collect();
    if dirs.len() != 1 {
        return Err("worktree remove needs one folder: the worktree's".into());
    }
    let mut req = Map::new();
    req.insert("op".into(), json!("worktree.remove"));
    req.insert("path".into(), json!((io.resolve)(dirs[0])));
    if rest.iter().any(|a| a == "--force") {
        req.insert("force".into(), json!(true));
    }
    let r = (io.request)(Value::Object(req), WORKTREE_REMOVE_WAIT).await?;
    let ended = r.get("endedSessions").cloned().unwrap_or(json!([]));
    if r.get("ok") != Some(&Value::Bool(true)) {
        let names: Vec<&str> = ended
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| text_field(s, "name").or(text_field(s, "sessionId")).unwrap_or(""))
            .collect();
        let also = if names.is_empty() {
            String::new()
        } else {
            format!("\n(ended meanwhile: {})", names.join(", "))
        };
        return Err(format!(
            "{}{also}",
            text_field(&r, "error").unwrap_or("worktree.remove failed")
        ));
    }
    let mut out = Map::new();
    out.insert("path".into(), r.get("path").cloned().unwrap_or(Value::Null));
    if let Some(b) = text_field(&r, "branch").filter(|b| !b.is_empty()) {
        out.insert("branch".into(), json!(b));
    }
    out.insert("ended".into(), ended);
    if let Some(w) = text_field(&r, "warning") {
        out.insert("warning".into(), json!(w));
    }
    (io.out)(&pretty(&Value::Object(out)));
    Ok(())
}

/// `gasho-daemon worktree name <DIR> (<NAME> | --clear)`.
async fn name_command(args: &[String], io: &WorktreeCliIo<'_>) -> Result<(), String> {
    let unknown: Vec<&str> = args
        .iter()
        .filter(|a| a.starts_with("--") && *a != "--clear")
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(format!("worktree name does not take {}", unknown.join(" ")));
    }
    let clear = args.iter().any(|a| a == "--clear");
    let given: Vec<&String> = args.iter().filter(|a| *a != "--clear").collect();
    if given.len() != if clear { 1 } else { 2 } {
        return Err(
            "worktree name needs the folder and one name (quote a name with spaces or \"#\"), or the folder and --clear"
                .into(),
        );
    }
    let mut req = Map::new();
    req.insert("op".into(), json!("worktree.name"));
    req.insert("path".into(), json!((io.resolve)(given[0])));
    if let Some(name) = given.get(1) {
        req.insert("name".into(), json!(name));
    }
    let r = (io.request)(Value::Object(req), REQUEST_WAIT).await?;
    if r.get("ok") != Some(&Value::Bool(true)) {
        return Err(text_field(&r, "error").unwrap_or("worktree.name failed").to_string());
    }
    let mut out = Map::new();
    out.insert("path".into(), r.get("path").cloned().unwrap_or(Value::Null));
    if let Some(n) = text_field(&r, "name").filter(|n| !n.is_empty()) {
        out.insert("name".into(), json!(n));
    }
    (io.out)(&pretty(&Value::Object(out)));
    Ok(())
}

/// A future boxed for the CLI's I/O.
pub fn boxed<'a, T>(f: impl Future<Output = T> + Send + 'a) -> BoxFuture<'a, T> {
    Box::pin(f)
}

#[cfg(all(test, unix))]
mod tests;
