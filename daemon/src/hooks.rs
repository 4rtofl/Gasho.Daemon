// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Receives Claude Code's hooks and the status line relay's reports (hooks.ts), as HTTP on a Unix socket in the state
// folder that only its owner can use (4rtofl/Gasho.Epic#1425). Every hook is answered with an empty 200 at once, except
// the ones the daemon holds (a PermissionRequest until it is answered, a PreToolUse while a message is typed; see
// permissions.rs and tool_hold.rs). The hooks "hooks install" writes are commands, `hooks relay <url>`, that post to
// it: the port in the URL names the socket (hook_socket_of). They are no HTTP hooks: with Claude Code's sandbox on,
// those to 127.0.0.1 were answered 403 and never reached the daemon (2.1.337), and the commands of hooks run outside
// the sandbox. On 127.0.0.1, the daemon takes only what the sessions started by a version before the socket send there:
// Claude's questions and the status line.
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gasho_os::fs::OpenPrivate;
use gasho_os::ipc::{LocalListener, LocalStream, blocking};
use gasho_protocol::{HookEvent, Int};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use crate::accept::{Accept, Acceptor};
use crate::agent_commands::program_before;
use crate::log;
use crate::util::{aside, clip, input_summary, non_empty, str_of};

pub const SECRET_HEADER: &str = "x-gasho-secret";
pub const SECRET_ENV: &str = "GASHO_HOOK_SECRET";
/// A body larger than this closes the connection unanswered.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// The connections one listener of the hooks takes at once: those whose hook waits for its answer do not count.
const MAX_CONNECTIONS: usize = 256;
/// A connection that has not sent the headers of a request by then is closed.
const HEADER_WAIT: Duration = Duration::from_secs(10);
/// The hook socket's path, in the environment of the sessions gasho-daemon starts.
pub const SOCKET_ENV: &str = "GASHO_HOOK_SOCKET";
/// A Unix socket's path is at most 103 bytes on macOS (107 on Linux).
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 103;
#[cfg(windows)]
const MAX_SOCKET_PATH: usize = gasho_os::ipc::MAX_PATH_BYTES;

/// The socket the hooks arrive on, in the state folder. The hooks in Claude Code's settings tell the gasho-daemons of
/// one user apart by the port of their URL (gasho_hook), so the socket's name has it: the hooks for another port do not
/// reach the gasho-daemon of this one.
pub fn hook_socket_of(state_dir: &Path, port: u16) -> PathBuf {
    crate::util::resolve(state_dir).join(format!("hooks-{port}.sock"))
}

/// The socket that the hooks' command with `url` relays to: `session`, the one in the environment of a session that
/// gasho-daemon started, when it is of the URL's port, else the one of the state folder.
pub fn relay_socket(url: &str, session: Option<PathBuf>, state_dir: &Path) -> Option<PathBuf> {
    let port = url
        .strip_prefix("http://127.0.0.1:")?
        .strip_suffix("/hooks")?
        .parse()
        .ok()?;
    let own = hook_socket_of(state_dir, port);
    Some(
        session
            .filter(|s| s.is_absolute() && s.file_name() == own.file_name())
            .unwrap_or(own),
    )
}

pub fn hook_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/hooks")
}

/// Events Gasho registers (HOOK_EVENTS in hooks.ts). SessionStart is left out: new sessions are found through `claude
/// agents --json`. PermissionRequest is held until it is answered (see permissions.rs), with a timeout of its own.
pub const HOOK_EVENTS: [&str; 9] = [
    "SessionEnd",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Notification",
    "Stop",
    "StopFailure",
    "PermissionRequest",
];

/// The words that end the hooks' command, after the program: `hooks relay <url>`.
fn relay_words(url: &str) -> [String; 3] {
    ["hooks".into(), "relay".into(), url.into()]
}

/// The words of the hooks: `program` (a path an update keeps, see install.rs) relaying to the hook server.
fn relay_command_words(program: &Path, port: u16) -> Vec<String> {
    let mut words = vec![program.to_string_lossy().into_owned()];
    words.extend(relay_words(&hook_url(port)));
    words
}

/// The `hooks` object to merge into ~/.claude/settings.json. It holds no secret: the command sends the one it finds
/// when it runs (GASHO_HOOK_SECRET, in Claude Code's environment or daemon.env).
pub fn hooks_config(program: &Path, port: u16) -> Value {
    hooks_of(crate::agent_commands::hook(&relay_command_words(program, port), 5))
}

/// The `hooks` object of the form "hooks install" wrote before `hooks relay` (HTTP hooks, the secret in a header), for
/// a version without `hooks relay` (see fit_hooks_to_current).
pub fn http_hooks_config(port: u16, secret: Option<&str>) -> Value {
    let mut handler = serde_json::json!({ "type": "http", "url": hook_url(port), "timeout": 5 });
    if let Some(s) = secret {
        let mut headers = serde_json::Map::new();
        headers.insert(SECRET_HEADER.into(), s.into());
        handler["headers"] = Value::Object(headers);
    }
    hooks_of(handler)
}

/// The `hooks` object with `handler` for each event (PermissionRequest with its own timeout).
fn hooks_of(handler: Value) -> Value {
    let mut hooks = serde_json::Map::new();
    for e in HOOK_EVENTS {
        let mut h = handler.clone();
        if e == "PermissionRequest" {
            h["timeout"] = crate::session_args::PERMISSION_TIMEOUT_S.into();
        }
        hooks.insert(e.into(), serde_json::json!([{ "hooks": [h] }]));
    }
    Value::Object(hooks)
}

/// How a hook "hooks install" wrote reaches the hook server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HookForm {
    /// The command `hooks relay`, as it writes now.
    Command,
    /// An HTTP hook, as it wrote before: Claude Code's sandbox answers it 403.
    Http,
}

/// Whether a hook of a settings file (one of a group's `hooks`) is one "hooks install" wrote for the hook server at
/// `url`, and of which form. A command of any program is one: the path changes when it is installed otherwise.
fn gasho_hook(h: &Value, url: &str) -> Option<HookForm> {
    match h.get("type").and_then(Value::as_str) {
        Some("http") => (h.get("url").and_then(Value::as_str) == Some(url)).then_some(HookForm::Http),
        Some("command") => program_before(h, &relay_words(url)).map(|_| HookForm::Command),
        _ => None,
    }
}

/// The events a Claude Code settings file (its text) sends to Gasho's hook server, through hooks of `form`.
pub fn installed_hook_events(settings_text: &str, port: u16, form: HookForm) -> Vec<String> {
    let Ok(settings) = serde_json::from_str::<Value>(settings_text) else {
        return Vec::new();
    };
    let url = hook_url(port);
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else {
        return Vec::new();
    };
    hooks
        .iter()
        .filter(|(_, groups)| {
            groups.as_array().is_some_and(|gs| {
                gs.iter().any(|g| {
                    g.get("hooks")
                        .and_then(Value::as_array)
                        .is_some_and(|hs| hs.iter().any(|h| gasho_hook(h, &url) == Some(form)))
                })
            })
        })
        .map(|(e, _)| e.clone())
        .collect()
}

/// The programs the hooks `hooks relay` for the hook server on `port` run, as their commands name them (unquoted), each
/// once, for doctor to tell whether they are still there.
pub fn relay_programs(settings_text: &str, port: u16) -> Vec<String> {
    let Ok(settings) = serde_json::from_str::<Value>(settings_text) else {
        return Vec::new();
    };
    let url = hook_url(port);
    let mut programs: Vec<String> = Vec::new();
    let groups = settings
        .get("hooks")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|h| h.values());
    let handlers = groups
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|g| g.get("hooks").and_then(Value::as_array))
        .flatten();
    for h in handlers {
        if gasho_hook(h, &url) != Some(HookForm::Command) {
            continue;
        }
        let Some(program) = program_before(h, &relay_words(&url)) else {
            continue;
        };
        if !programs.contains(&program) {
            programs.push(program);
        }
    }
    programs
}

/// Merges Gasho's hooks into a Claude Code settings file, replacing the earlier Gasho hooks for the same hook server
/// (HTTP ones too). Writes a backup next to the file first; returns its path ("" when there was no file).
pub fn install_hooks(settings_file: &Path, program: &Path, port: u16) -> Result<String, String> {
    merge_hooks(settings_file, &hooks_config(program, port), port)
}

/// Takes Gasho's hooks for the hook server on `port` out of a Claude Code settings file, with a backup next to it.
/// Returns whether it had any.
#[cfg(any(windows, test))]
pub fn remove_hooks(settings_file: &Path, port: u16) -> Result<bool, String> {
    let text = std::fs::read_to_string(settings_file).unwrap_or_default();
    if [HookForm::Command, HookForm::Http]
        .iter()
        .all(|f| installed_hook_events(&text, port, *f).is_empty())
    {
        return Ok(false);
    }
    merge_hooks(settings_file, &Value::Object(Default::default()), port).map(|_| true)
}

/// Puts `ours` (a `hooks` object) in place of the Gasho hooks of a Claude Code settings file for the hook server on
/// `port`, of either form, as install_hooks; returns the backup's path ("" when there was no file). Another's hook in
/// one group with Gasho's stays there.
fn merge_hooks(settings_file: &Path, ours: &Value, port: u16) -> Result<String, String> {
    let shown = settings_file.display();
    let original = match std::fs::read_to_string(settings_file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{shown}: {e}")),
    };
    let mut settings = match &original {
        Some(t) => serde_json::from_str::<Value>(t).map_err(|e| format!("{shown}: {e}"))?,
        None => Value::Object(serde_json::Map::new()),
    };
    // JSON.parse may give something other than an object; Object properties are then set on nothing.
    let Some(obj) = settings.as_object_mut() else {
        return Err(format!("{shown}: not a JSON object"));
    };
    let url = hook_url(port);
    let mut hooks = match obj.get("hooks") {
        Some(Value::Object(h)) => h.clone(),
        _ => serde_json::Map::new(),
    };
    for event in HOOK_EVENTS {
        let groups = hooks.get(event).and_then(Value::as_array).cloned().unwrap_or_default();
        let mut kept: Vec<Value> = groups
            .into_iter()
            .filter_map(|mut g| {
                let mut only_ours = false;
                if let Some(hs) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                    let before = hs.len();
                    hs.retain(|h| gasho_hook(h, &url).is_none());
                    only_ours = hs.is_empty() && before > 0;
                }
                (!only_ours).then_some(g)
            })
            .collect();
        kept.extend(ours[event].as_array().cloned().unwrap_or_default());
        if kept.is_empty() {
            hooks.shift_remove(event);
        } else {
            hooks.insert(event.into(), Value::Array(kept));
        }
    }
    obj.insert("hooks".into(), Value::Object(hooks));
    let mut backup = String::new();
    if let Some(o) = &original {
        backup = keep_backup(settings_file, o, crate::util::now_ms()).map_err(|e| format!("backup of {shown}: {e}"))?;
    }
    write_whole(settings_file, &format!("{}\n", crate::js::stringify_pretty(&settings)))
        .map_err(|e| format!("{shown}: {e}"))?;
    tidy_backups(settings_file, &backup);
    Ok(backup)
}

/// Writes `text` beside `settings_file` as its backup of the time `at` (milliseconds), for this user alone; of the
/// next time when there is one of that name already. Returns its path.
fn keep_backup(settings_file: &Path, text: &str, mut at: i64) -> std::io::Result<String> {
    loop {
        let backup = format!("{}.gasho-backup-{at}", settings_file.display());
        match create_private(Path::new(&backup), text) {
            Ok(()) => return Ok(backup),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => at += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Leaves the two newest backups of `settings_file`, for this user alone (an older version made them as anybody may
/// read them), and removes the others. `made`, the one just written ("" when none was), is one of the two whatever the
/// times of the others say. What cannot be done is logged: the settings are written by now.
fn tidy_backups(settings_file: &Path, made: &str) {
    let Some(name) = settings_file.file_name() else {
        return;
    };
    let prefix = format!("{}.gasho-backup-", name.to_string_lossy());
    let dir = match settings_file.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let Ok(files) = std::fs::read_dir(dir) else {
        return;
    };
    let made = Path::new(made).file_name();
    let mut backups: Vec<(bool, u64, PathBuf)> = files
        .filter_map(|f| {
            let f = f.ok()?;
            // Files only: a link of that name is none of ours, and would be followed.
            if !f.file_type().ok()?.is_file() {
                return None;
            }
            let file_name = f.file_name();
            let at = file_name.to_str()?.strip_prefix(&prefix)?.parse::<u64>().ok()?;
            Some((Some(file_name.as_os_str()) == made, at, f.path()))
        })
        .collect();
    backups.sort();
    backups.reverse();
    for (i, (_, _, backup)) in backups.iter().enumerate() {
        let done = if i < 2 {
            gasho_os::fs::make_private(backup)
        } else {
            std::fs::remove_file(backup)
        };
        if let Err(e) = done {
            log!("could not tidy the backup {}: {e}", backup.display());
        }
    }
}

/// Makes `file` with `text` in it, for this user alone (0600) from the start; fails when something is there already, a
/// link too.
pub(crate) fn create_private(file: &Path, text: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .private()
        .open(file)?;
    f.write_all(text.as_bytes()).inspect_err(|_| {
        let _ = std::fs::remove_file(file);
    })
}

/// Replaces the HTTP hooks an older "hooks install" wrote into a Claude Code settings file for the hook server on `port`
/// by the ones it writes now, with `program` (lasting_program): none but Claude's questions arrive on the port any more
/// (4rtofl/Gasho.Epic#1555). Returns the backup's path, or None when the file has no such hook (no file, `hooks relay`
/// ones already, those for another port, none of Gasho's) and is left as it is.
fn http_hooks_to_relay(settings_file: &Path, program: &Path, port: u16) -> Result<Option<String>, String> {
    let shown = settings_file.display();
    let text = match std::fs::read_to_string(settings_file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{shown}: {e}")),
    };
    // installed_hook_events takes what is not JSON for a file without hooks.
    serde_json::from_str::<Value>(&text).map_err(|e| format!("{shown}: {e}"))?;
    // Only in the events install_hooks replaces: one elsewhere would stay, and be found again at each start.
    if !installed_hook_events(&text, port, HookForm::Http)
        .iter()
        .any(|e| HOOK_EVENTS.contains(&e.as_str()))
    {
        return Ok(None);
    }
    // A command of no program would fail at every hook.
    if program.as_os_str().is_empty() {
        return Err("could not tell where this gasho-daemon is, to write it into the hooks".into());
    }
    install_hooks(settings_file, program, port).map(Some)
}

/// http_hooks_to_relay when gasho-daemon has started, so that an update needs no `hooks install` again. What it did, and
/// what goes wrong, is logged: nothing here may fail the start.
pub fn replace_http_hooks(settings_file: &Path, program: &Path, port: u16, log: &dyn Fn(&str)) {
    match http_hooks_to_relay(settings_file, program, port) {
        Ok(Some(backup)) => log(&format!(
            "the hooks in {} were HTTP ones, which no longer reach gasho-daemon; they run `hooks relay` now (backup: {backup})",
            settings_file.display()
        )),
        Ok(None) => {}
        Err(e) => log(&format!("could not replace the HTTP hooks: {e}")),
    }
}

/// Writes a settings file at once (written aside and renamed over it), so that a Claude Code that reads it again as it
/// changes never reads half of it. Through a link (settings kept with dotfiles), the file it links to is written, with
/// the mode it had; one that was not there is for this user alone.
pub(crate) fn write_whole(file: &Path, text: &str) -> std::io::Result<()> {
    // A link to a file not there yet is written through too.
    let real = gasho_os::fs::real_path(file).unwrap_or_else(|_| match std::fs::read_link(file) {
        Ok(to) => file.parent().map_or(to.clone(), |d| d.join(&to)),
        Err(_) => file.to_path_buf(),
    });
    let mut tmp = real.clone().into_os_string();
    tmp.push(format!(".gasho-{}", std::process::id()));
    let tmp = std::path::PathBuf::from(tmp);
    // ~/.claude is there once Claude Code has run.
    if let Some(dir) = real.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // What a process of the same id left, with whatever mode it has.
    let _ = std::fs::remove_file(&tmp);
    create_private(&tmp, text)?;
    if let Ok(m) = std::fs::metadata(&real) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    std::fs::rename(&tmp, &real).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Whether the gasho-daemon in a folder of `versions` has `hooks relay`: its usage lists it (one that cannot be run, or
/// the TypeScript one, has not). Asked only when `current` changes (fit_hooks_to_current). Called on the thread that
/// starts the other processes (runtime() in main.rs): one that got the pipe of the answer would have it say no.
pub fn version_relays(dir: &Path) -> bool {
    let program = crate::install::binary_in(dir);
    if !crate::install::executable(&program) {
        return false;
    }
    let Ok(child) = std::process::Command::new(&program)
        .arg("help")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let Ok(Ok(out)) = rx.recv_timeout(Duration::from_secs(5)) else {
        return false;
    };
    let said = [out.stdout, out.stderr].concat();
    String::from_utf8_lossy(&said).contains("hooks relay")
}

/// Turns the hooks `hooks relay` of a Claude Code settings file for the hook server on `port` back into the HTTP ones
/// "hooks install" wrote before (with `secret`), for a version that has no `hooks relay`: their command would fail at
/// each hook, and the permission prompts would not reach Gasho. Returns the backup's path, or None when the file has
/// none of them (no file, HTTP hooks already, none of Gasho's).
pub fn hooks_back_to_http(settings_file: &Path, port: u16, secret: Option<&str>) -> Result<Option<String>, String> {
    let text = match std::fs::read_to_string(settings_file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", settings_file.display())),
    };
    if installed_hook_events(&text, port, HookForm::Command).is_empty() {
        return Ok(None);
    }
    merge_hooks(settings_file, &http_hooks_config(port, secret), port).map(Some)
}

/// After `current` changed to another version (an update, or one that went back by itself): when that version has no
/// `hooks relay`, the hooks in ~/.claude/settings.json go back to the HTTP form it writes and reads (a version with it
/// replaces them again when it starts, replace_http_hooks). Only ~/.claude/settings.json: a file `hooks install
/// --settings` named is not known here. Nothing here may fail what called it; what goes wrong is logged.
pub fn fit_hooks_to_current(layout: &crate::install::Layout, log: &dyn Fn(&str)) {
    let port = match crate::config::hook_port() {
        Ok(p) => p,
        Err(e) => return log(&format!("could not fit the hooks to the version switched to: {e}")),
    };
    let secret = std::env::var(SECRET_ENV).ok().filter(|s| !s.is_empty());
    // As doctor reads it.
    let file = std::env::var_os("GASHO_CLAUDE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::util::home_dir().join(".claude"))
        .join("settings.json");
    fit_hooks(layout, &file, port, secret.as_deref(), log);
}

/// fit_hooks_to_current with the settings file, the hook server's port and the secret given.
pub(crate) fn fit_hooks(
    layout: &crate::install::Layout,
    file: &Path,
    port: u16,
    secret: Option<&str>,
    log: &dyn Fn(&str),
) {
    let Some(version) = crate::self_update::current_version(layout) else {
        return;
    };
    if version_relays(&crate::install::version_dir(layout, &version)) {
        return;
    }
    match hooks_back_to_http(file, port, secret) {
        Ok(Some(backup)) => log(&format!(
            "{version} has no `hooks relay`: the hooks in {} are HTTP ones again (backup: {backup})",
            file.display()
        )),
        Ok(None) => {}
        Err(e) => log(&format!("could not fit the hooks to {version}: {e}")),
    }
}

/// `hooks relay <url>`, the hooks' command: passes a hook (its JSON, read from stdin) to the hook server on `socket`
/// (relay_socket) with `secret`, and returns the body of the answer, for Claude Code to read on stdout. None when the
/// server is away or refuses it: Claude Code then goes on as without the hook. No time limit: Claude Code ends the
/// command at the hook's timeout, and the server sees the connection close.
pub fn relay(socket: &Path, input: &[u8], secret: Option<&str>) -> Option<Vec<u8>> {
    let (status, body) = request(socket, "POST /hooks", input, secret, None).ok()?;
    (status == 200).then_some(body)
}

/// Sends the hook server on `socket` one request (`what`: its method and its path; `body`: JSON), and reads the answer:
/// its status and its body. `limit`: how long each write and each read may take.
pub fn request(
    socket: &Path,
    what: &str,
    body: &[u8],
    secret: Option<&str>,
    limit: Option<Duration>,
) -> std::io::Result<(u16, Vec<u8>)> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    if secret.is_some_and(|s| s.chars().any(char::is_control)) {
        return Err(bad("the secret cannot be sent in a header"));
    }
    let secret = secret.map_or(String::new(), |s| format!("{SECRET_HEADER}: {s}\r\n"));
    let head = format!(
        "{what} HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{secret}connection: close\r\n\r\n",
        body.len()
    );
    let mut c = blocking::LocalStream::connect(socket)?;
    c.set_write_timeout(limit)?;
    c.set_read_timeout(limit)?;
    c.write_all(head.as_bytes())?;
    c.write_all(body)?;
    let mut answer = Vec::new();
    c.take(2 * MAX_BODY as u64).read_to_end(&mut answer)?;
    let end = answer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| bad("no answer"))?;
    let head = String::from_utf8_lossy(&answer[..end]).into_owned();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("not an answer in HTTP"))?;
    let length = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())?
    });
    let body = answer.split_off(end + 4);
    if length.is_some_and(|n| n != body.len()) {
        return Err(bad("the answer was cut off"));
    }
    Ok((status, body))
}

/// Whether a prompt is one Claude Code submitted by itself: a background task or subagent ended, or another agent or
/// session sent a message (`^\s*<(task-notification|agent-message|cross-session-message)[\s>]`).
fn automatic_prompt(prompt: &str) -> bool {
    let rest = prompt.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    ["<task-notification", "<agent-message", "<cross-session-message"]
        .iter()
        .any(|tag| {
            rest.strip_prefix(tag)
                .and_then(|after| after.chars().next())
                .is_some_and(|c| c == '>' || c.is_whitespace() || c == '\u{feff}')
        })
}

/// Reduces a hook payload to what the dashboard needs (summarizeHook). Tool inputs and outputs are not forwarded in
/// full.
pub fn summarize_hook(p: &Value, now: i64) -> Option<HookEvent> {
    let event = non_empty(p, "hook_event_name")?.to_string();
    let session_id = non_empty(p, "session_id")?.to_string();
    let mut ev = HookEvent {
        at: Int(now),
        automatic: None,
        cwd: non_empty(p, "cwd").map(str::to_string),
        event,
        notification: None,
        notification_type: None,
        session_id,
        summary: None,
        tool_name: non_empty(p, "tool_name").map(str::to_string),
    };
    let text = |k: &str| str_of(p.get(k));
    match ev.event.as_str() {
        "UserPromptSubmit" => {
            let prompt = text("prompt").unwrap_or("");
            ev.summary = Some(clip(prompt, 300));
            if automatic_prompt(prompt) {
                ev.automatic = Some(true);
            }
        }
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest" => {
            ev.summary = Some(input_summary(p.get("tool_input"), 200));
        }
        "Notification" => {
            ev.notification_type = text("notification_type").map(str::to_string);
            ev.summary = Some(clip(text("message").unwrap_or(""), 300));
        }
        "Stop" | "SubagentStop" => ev.summary = Some(clip(text("last_assistant_message").unwrap_or(""), 300)),
        "StopFailure" => ev.summary = Some(clip(text("error").or_else(|| text("message")).unwrap_or(""), 300)),
        "SessionEnd" => ev.summary = text("reason").map(str::to_string),
        _ => {}
    }
    Some(ev)
}

/// What the hook server passes on.
pub enum Received {
    /// A hook (POST /hooks), answered already.
    Hook(Value),
    /// What a session's status line relay sent (POST /statusline).
    StatusLine(Value),
    /// A message about to reach Claude in a session Gasho started (POST /prompt): answered with what is told with it.
    /// Not one of the hooks: "hooks install" may tell of the same message there.
    Prompt(Value),
}

/// A hook whose response waits: for the body of the reply (None: an empty one). `dropped` is called when the connection
/// closes before that (Claude Code gave up on it).
pub struct Hold {
    pub reply: oneshot::Receiver<Option<Value>>,
    pub dropped: Option<Box<dyn FnOnce() + Send>>,
}

impl Hold {
    /// One answered at once.
    pub fn answered(body: Value) -> Hold {
        let (tx, reply) = oneshot::channel();
        let _ = tx.send(Some(body));
        Hold { reply, dropped: None }
    }
}

/// What the hook server calls with each request: a hook it holds returns how.
pub type OnReceived = Arc<dyn Fn(Received) -> Option<Hold> + Send + Sync>;

/// Calls `dropped` unless disarmed: the response was sent.
struct DropGuard(Option<Box<dyn FnOnce() + Send>>);

impl Drop for DropGuard {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Logs a rejected request at most once a minute.
struct Rejections {
    last: Mutex<Option<Instant>>,
}

impl Rejections {
    fn reject(&self, status: StatusCode, why: String) -> Response<Full<Bytes>> {
        let mut last = self.last.lock().unwrap();
        if last.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            *last = Some(Instant::now());
            log!("rejected a hook {why}");
        }
        empty(status, false)
    }
}

/// The answer to a hook: a JSON body, or an empty one.
fn json_reply(body: Option<Value>) -> Response<Full<Bytes>> {
    let Some(body) = body else {
        return empty(StatusCode::OK, true);
    };
    let text = crate::js::stringify(&body);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .header("content-length", text.len())
        .body(Full::new(Bytes::from(text)))
        .expect("a response with valid headers")
}

fn empty(status: StatusCode, json: bool) -> Response<Full<Bytes>> {
    let mut r = Response::builder().status(status);
    if json {
        r = r
            .header("content-type", "application/json")
            .header("content-length", "0");
    }
    r.body(Full::new(Bytes::new())).expect("a response with valid headers")
}

/// Where a request came in.
#[derive(Clone, Copy, PartialEq)]
enum Via {
    Socket,
    /// 127.0.0.1: the sessions started by a version before the socket.
    Port,
}

/// How the requests that come in one way are answered.
#[derive(Clone)]
struct Server {
    via: Via,
    secret: Option<Arc<str>>,
    rejections: Arc<Rejections>,
    on: OnReceived,
}

impl Server {
    fn new(via: Via, secret: Option<String>, on: OnReceived) -> Server {
        Server {
            via,
            secret: secret.map(Arc::from),
            rejections: Arc::new(Rejections { last: Mutex::new(None) }),
            on,
        }
    }

    /// Answers what comes on a connection, which has `slot` of the connections at once.
    fn take(
        &self,
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        slot: OwnedSemaphorePermit,
        header_wait: Duration,
    ) {
        let server = self.clone();
        let slot: Slot = Arc::new(Mutex::new(Some(slot)));
        tokio::spawn(async move {
            let service = service_fn(move |req| handle(req, server.clone(), slot.clone()));
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(header_wait)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

/// The place of a connection among those at once, until its hook is held.
type Slot = Arc<Mutex<Option<OwnedSemaphorePermit>>>;

/// Claude's question, which the sessions gasho-daemon starts send by themselves (question_hooks).
fn is_question(p: &Value) -> bool {
    p["hook_event_name"] == "PermissionRequest" && p["tool_name"] == "AskUserQuestion"
}

async fn handle(
    req: Request<Incoming>,
    server: Server,
    slot: Slot,
) -> Result<Response<Full<Bytes>>, Box<dyn std::error::Error + Send + Sync>> {
    let Server {
        via,
        secret,
        rejections,
        on,
    } = server;
    let target = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("");
    let received: fn(Value) -> Received = match target {
        "/hooks" => Received::Hook,
        "/statusline" => Received::StatusLine,
        "/prompt" => Received::Prompt,
        _ => return Ok(empty(StatusCode::NOT_FOUND, false)),
    };
    let (hook, status_line) = (target == "/hooks", target == "/statusline");
    if req.method() != Method::POST {
        return Ok(empty(StatusCode::NOT_FOUND, false));
    }
    let headers = req.headers();
    // A web page open in a browser on this machine can post here too. The browser sends Origin with it, and sends it
    // without asking first (CORS) only as text/plain or a form. Claude Code's hooks and the relay send JSON, no Origin.
    if let Some(origin) = headers.get("origin") {
        let origin = String::from_utf8_lossy(origin.as_bytes()).into_owned();
        return Ok(rejections.reject(
            StatusCode::FORBIDDEN,
            format!(
                "with an Origin header ({}), sent by a web page",
                aside(clip(&origin, 100))
            ),
        ));
    }
    let ty = headers
        .get("content-type")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .unwrap_or_default();
    if !ty
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("application/json")
    {
        return Ok(rejections.reject(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("that is not application/json ({})", aside(clip(&ty, 100))),
        ));
    }
    if let Some(secret) = &secret
        && headers.get(SECRET_HEADER).map(|v| v.as_bytes()) != Some(secret.as_bytes())
    {
        return Ok(rejections.reject(
            StatusCode::UNAUTHORIZED,
            format!(
                "without a valid {SECRET_HEADER} header (the hooks send the {SECRET_ENV} of daemon.env; run \"hooks install\" again if they are HTTP hooks)"
            ),
        ));
    }
    // Too large: the error closes the connection without an answer, as hooks.ts's req.destroy() does.
    let body = Limited::new(req.into_body(), MAX_BODY).collect().await?.to_bytes();
    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => Some(v),
        Ok(_) => None,
        Err(e) => {
            log!("ignored a hook body that is not JSON {e}");
            None
        }
    };
    let older = status_line || (hook && payload.as_ref().is_some_and(is_question));
    if via == Via::Port && !older {
        return Ok(rejections.reject(
            StatusCode::FORBIDDEN,
            "on 127.0.0.1, where only the questions and the status line of the sessions an older gasho-daemon started are taken (run \"hooks install\" again if the hooks are HTTP ones)".into(),
        ));
    }
    let hold = payload.and_then(|p| on(received(p)));
    let Some(hold) = hold else {
        return Ok(empty(StatusCode::OK, true));
    };
    // One that waits for its answer (up to an hour for a permission) leaves its place to others.
    slot.lock().unwrap().take();
    // Dropped with this future when the connection closes first (hyper drops it then). The reply is declared after it,
    // so that it is dropped first: `dropped` can tell whether another hook still waits for the same request.
    let mut guard = DropGuard(hold.dropped);
    let mut reply = hold.reply;
    let body = (&mut reply).await.ok().flatten();
    guard.0 = None;
    // Nothing more is taken on a connection that has no place.
    let mut response = json_reply(body);
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    Ok(response)
}

/// Why there is no hook socket.
#[derive(Debug)]
pub enum SocketError {
    /// Another gasho-daemon with the same state folder answers on it.
    Taken,
    Other(String),
}

/// Listens on `socket`, which only its owner can use: passes every hook to `on`, and answers it with an empty 200, or
/// when `on` says for a hook it holds; the relay posts to /statusline with the same secret. A socket left there by a
/// gasho-daemon that ended is replaced.
pub async fn start_hook_socket(socket: &Path, secret: Option<String>, on: OnReceived) -> Result<(), SocketError> {
    start_hook_socket_with(socket, secret, on, Limits::default()).await
}

/// What the hook server allows of the connections of one listener.
#[derive(Clone, Copy)]
struct Limits {
    /// The connections at once, without those whose hook is held.
    connections: usize,
    /// For the headers of a request.
    header_wait: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            connections: MAX_CONNECTIONS,
            header_wait: HEADER_WAIT,
        }
    }
}

async fn start_hook_socket_with(
    socket: &Path,
    secret: Option<String>,
    on: OnReceived,
    limits: Limits,
) -> Result<(), SocketError> {
    let other = |e: std::io::Error| SocketError::Other(e.to_string());
    let length = socket.as_os_str().len();
    if length > MAX_SOCKET_PATH {
        return Err(SocketError::Other(format!(
            "its path is too long ({length} bytes, {MAX_SOCKET_PATH} at most)"
        )));
    }
    own_folder(socket.parent().unwrap_or(Path::new("/"))).map_err(SocketError::Other)?;
    if LocalStream::connect(socket).await.is_ok() {
        return Err(SocketError::Taken);
    }
    let _ = std::fs::remove_file(socket);
    let listener = LocalListener::bind(socket).map_err(other)?;
    if let Err(e) = gasho_os::fs::make_private(socket) {
        let _ = std::fs::remove_file(socket);
        return Err(other(e));
    }
    log!("hooks: listening on {}", socket.display());
    let server = Server::new(Via::Socket, secret, on);
    tokio::spawn(serve_hooks(listener, server, limits));
    Ok(())
}

/// Takes the connections of `listener` and answers what comes on them.
async fn serve_hooks(listener: impl Accept, server: Server, limits: Limits) {
    let slots = Arc::new(Semaphore::new(limits.connections));
    let mut listener = Acceptor::new(listener, "hooks");
    loop {
        // Never closed. Past the limit, what connects waits to be taken.
        let Ok(slot) = slots.clone().acquire_owned().await else {
            return;
        };
        let stream = listener.next().await;
        server.take(stream, slot, limits.header_wait);
    }
}

/// Makes sure that only this user can enter `dir`: narrows its mode, and refuses another user's.
pub(crate) fn own_folder(dir: &Path) -> Result<(), String> {
    let of = |e: std::io::Error| format!("{}: {e}", dir.display());
    // Where the folder is reached through a link, the folder it leads to is asked.
    let dir = &gasho_os::fs::real_path(dir).map_err(of)?;
    if !gasho_os::fs::is_own(dir).map_err(of)? {
        return Err(format!("{} belongs to another user", dir.display()));
    }
    if !gasho_os::fs::is_private(dir).map_err(of)? {
        let mode = gasho_os::fs::mode_of(&std::fs::metadata(dir).map_err(of)?);
        crate::config::close_state_dir(dir).map_err(of)?;
        log!("{} was {mode:o}; it is 700 now", dir.display());
    }
    Ok(())
}

/// Listens on 127.0.0.1:`port` for the sessions started by a version before the socket: takes Claude's questions and
/// the status line, as start_hook_socket does, and refuses the other hooks.
pub async fn start_hook_port(port: u16, secret: Option<String>, on: OnReceived) -> std::io::Result<()> {
    serve_port(
        TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await?,
        secret,
        on,
    );
    Ok(())
}

fn serve_port(listener: TcpListener, secret: Option<String>, on: OnReceived) {
    if let Ok(a) = listener.local_addr() {
        log!("hooks: listening on {a} for the sessions an older gasho-daemon started");
    }
    let server = Server::new(Via::Port, secret, on);
    tokio::spawn(serve_hooks(listener, server, Limits::default()));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::accept::fake::Flaky;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    /// Posts `body` to `path` on a connection and returns it, to read the response from or to close.
    async fn post_on<C: AsyncWrite + Unpin>(mut c: C, path: &str, body: &Value) -> C {
        let text = body.to_string();
        let req = format!(
            "POST {path} HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        c.write_all(req.as_bytes()).await.unwrap();
        c
    }

    /// Posts a hook to the hook socket.
    async fn post(socket: &Path, body: &Value) -> LocalStream {
        post_on(LocalStream::connect(socket).await.unwrap(), "/hooks", body).await
    }

    async fn answer_of(mut c: impl AsyncRead + Unpin) -> String {
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        out
    }

    async fn body_of(c: impl AsyncRead + Unpin) -> String {
        answer_of(c).await.split("\r\n\r\n").nth(1).unwrap_or("").to_string()
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn nothing() -> OnReceived {
        Arc::new(|_| None)
    }

    /// The command of the hook that relays to the hook server on `port`.
    fn relay_command(program: &Path, port: u16) -> String {
        crate::session_args::command_of(&relay_command_words(program, port))
    }

    // 4rtofl/Gasho.Epic#1425
    #[tokio::test]
    async fn the_hook_socket_is_its_owners_alone_in_a_folder_that_is_too() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let socket = hook_socket_of(dir.path(), 7741);
        assert_eq!(socket, dir.path().join("hooks-7741.sock"));
        // Left by a gasho-daemon that ended: replaced.
        // Made by a socket that nobody can connect to: a child that another test starts at that moment may get it, and
        // keep it open (macOS opens no socket that a child does not get).
        drop(std::os::unix::net::UnixDatagram::bind(&socket).unwrap());
        start_hook_socket(&socket, None, nothing()).await.unwrap();
        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(&socket), 0o600);
        let stop = json!({ "hook_event_name": "Stop", "session_id": "s1" });
        assert!(
            answer_of(post(&socket, &stop).await)
                .await
                .starts_with("HTTP/1.1 200 OK\r\n")
        );

        // One that answers is another gasho-daemon's, and is left alone.
        let second = start_hook_socket(&socket, None, nothing()).await;
        assert!(matches!(second, Err(SocketError::Taken)), "{second:?}");
        assert!(LocalStream::connect(&socket).await.is_ok());

        // A path too long for a socket, and a folder that is not this user's: no socket.
        let long = dir.path().join("x".repeat(100));
        std::fs::create_dir(&long).unwrap();
        let socket = hook_socket_of(&long, 7741);
        let made = start_hook_socket(&socket, None, nothing()).await;
        assert!(matches!(made, Err(SocketError::Other(_))), "{made:?}");
        assert!(!socket.exists());
        if crate::claude_tmp::uid() != 0 {
            let socket = hook_socket_of(Path::new("/usr"), 7741);
            let made = start_hook_socket(&socket, None, nothing()).await;
            assert!(matches!(made, Err(SocketError::Other(_))), "{made:?}");
            assert!(!socket.exists());
        }
    }

    // 4rtofl/Gasho.Epic#1425: what the sessions an older version started post to the port.
    #[tokio::test]
    async fn the_port_takes_the_questions_and_the_status_line_of_older_sessions_and_refuses_the_other_hooks() {
        let got = Arc::new(Mutex::new(Vec::<Value>::new()));
        let answer = json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } });
        let on: OnReceived = {
            let (got, answer) = (got.clone(), answer.clone());
            Arc::new(move |r| match r {
                Received::Hook(p) => {
                    got.lock().unwrap().push(p);
                    let (tx, rx) = oneshot::channel();
                    tx.send(Some(answer.clone())).unwrap();
                    Some(Hold {
                        reply: rx,
                        dropped: None,
                    })
                }
                Received::StatusLine(p) | Received::Prompt(p) => {
                    got.lock().unwrap().push(p);
                    None
                }
            })
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        serve_port(listener, None, on);
        let send = async |path: &str, body: &Value| {
            let c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            answer_of(post_on(c, path, body).await).await
        };

        let question =
            json!({ "hook_event_name": "PermissionRequest", "session_id": "s1", "tool_name": "AskUserQuestion" });
        let said = send("/hooks", &question).await;
        assert!(said.starts_with("HTTP/1.1 200 OK\r\n"), "{said}");
        assert_eq!(
            serde_json::from_str::<Value>(said.split("\r\n\r\n").nth(1).unwrap()).unwrap(),
            answer
        );
        let line = json!({ "session_id": "s1", "context_window": {} });
        assert!(send("/statusline", &line).await.starts_with("HTTP/1.1 200 OK\r\n"));
        assert_eq!(*got.lock().unwrap(), [question, line]);

        got.lock().unwrap().clear();
        for event in HOOK_EVENTS {
            for tool in ["Bash", "AskUserQuestion"] {
                if (event, tool) == ("PermissionRequest", "AskUserQuestion") {
                    continue;
                }
                let hook = json!({ "hook_event_name": event, "session_id": "s1", "tool_name": tool });
                let said = send("/hooks", &hook).await;
                assert!(said.starts_with("HTTP/1.1 403 Forbidden\r\n"), "{event} {tool}: {said}");
            }
        }
        assert_eq!(*got.lock().unwrap(), Vec::<Value>::new());
    }

    // The hooks' URL says which gasho-daemon they are for, by its port: this session's, else the one of the state folder.
    #[test]
    fn the_relays_url_names_the_socket_it_goes_to() {
        let state = Path::new("/state");
        let of = |url: &str, session: Option<&str>| relay_socket(url, session.map(PathBuf::from), state);
        let default = Some(PathBuf::from("/state/hooks-7741.sock"));
        assert_eq!(of("http://127.0.0.1:7741/hooks", None), default);
        assert_eq!(
            of("http://127.0.0.1:7741/hooks", Some("/other/hooks-7741.sock")),
            Some(PathBuf::from("/other/hooks-7741.sock"))
        );
        assert_eq!(
            of("http://127.0.0.1:7741/hooks", Some("/other/hooks-7811.sock")),
            default
        );
        assert_eq!(of("http://127.0.0.1:x/hooks", None), None);
        assert_eq!(of("https://example.com/hooks", None), None);
    }

    /// permissions.test.ts: the hook server holds a PermissionRequest until it is answered, answers other hooks at
    /// once, and drops a request whose connection closed.
    #[test]
    fn the_hook_server_holds_a_hook_until_it_is_answered_and_answers_others_at_once() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let events = Arc::new(Mutex::new(Vec::<String>::new()));
            let replies = Arc::new(Mutex::new(Vec::<oneshot::Sender<Option<Value>>>::new()));
            let dropped = Arc::new(Mutex::new(0));
            let on: OnReceived = {
                let (events, replies, dropped) = (events.clone(), replies.clone(), dropped.clone());
                Arc::new(move |r| {
                    let Received::Hook(p) = r else { return None };
                    let name = p["hook_event_name"].as_str().unwrap_or("").to_string();
                    events.lock().unwrap().push(name.clone());
                    if name != "PermissionRequest" {
                        return None;
                    }
                    let (tx, rx) = oneshot::channel();
                    replies.lock().unwrap().push(tx);
                    let dropped = dropped.clone();
                    Some(Hold {
                        reply: rx,
                        dropped: Some(Box::new(move || *dropped.lock().unwrap() += 1)),
                    })
                })
            };
            let dir = tempfile::tempdir().unwrap();
            let socket = &hook_socket_of(dir.path(), 7741);
            start_hook_socket(socket, None, on).await.unwrap();
            let stop = post(socket, &json!({ "hook_event_name": "Stop", "session_id": "s1" })).await;
            assert_eq!(body_of(stop).await, "");
            let held = post(socket, &json!({ "hook_event_name": "PermissionRequest", "session_id": "s1" })).await;
            while replies.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let answer = json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } });
            replies.lock().unwrap().remove(0).send(Some(answer.clone())).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&body_of(held).await).unwrap(), answer);
            assert_eq!(*events.lock().unwrap(), ["Stop", "PermissionRequest"]);
            assert_eq!(*dropped.lock().unwrap(), 0);

            // Claude Code gives up (closes the connection): the request is dropped.
            let gone = post(socket, &json!({ "hook_event_name": "PermissionRequest", "session_id": "s1" })).await;
            while replies.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(gone);
            for _ in 0..500 {
                if *dropped.lock().unwrap() == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(*dropped.lock().unwrap(), 1);
        });
    }

    const STOP: &str = r#"{"hook_event_name":"Stop","session_id":"s1"}"#;

    /// A hook server on a socket in `dir` with these limits, which holds every PermissionRequest.
    async fn holding_server(dir: &Path, limits: Limits) -> (PathBuf, Held) {
        let held = Held::default();
        let keep = held.clone();
        let on: OnReceived = Arc::new(move |r| {
            let Received::Hook(p) = r else { return None };
            if p["hook_event_name"] != "PermissionRequest" {
                return None;
            }
            let (tx, reply) = oneshot::channel();
            keep.lock().unwrap().push(tx);
            Some(Hold { reply, dropped: None })
        });
        let socket = hook_socket_of(dir, 7741);
        start_hook_socket_with(&socket, None, on, limits).await.unwrap();
        (socket, held)
    }

    type Held = Arc<Mutex<Vec<oneshot::Sender<Option<Value>>>>>;

    async fn wait_for_held(held: &Held, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while held.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    /// What comes on a connection until the server closes it, if it does so in `wait`.
    async fn until_closed(c: &mut LocalStream, wait: Duration) -> Option<String> {
        let mut out = Vec::new();
        // A connection closed with something unread may end in an error: closed all the same.
        let _ = tokio::time::timeout(wait, c.read_to_end(&mut out)).await.ok()?;
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    async fn is_answered(socket: &Path, wait: Duration) -> bool {
        let stop: Value = serde_json::from_str(STOP).unwrap();
        let mut c = post(socket, &stop).await;
        until_closed(&mut c, wait)
            .await
            .is_some_and(|said| said.starts_with("HTTP/1.1 200 OK\r\n"))
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test(start_paused = true)]
    async fn a_hook_listener_that_keeps_failing_is_tried_again_with_a_pause_and_logged_a_few_times() {
        let error = "the hook listener has no file descriptor (test)";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let listener = Flaky::new(listener, usize::MAX, error);
        let tries = listener.tries();
        let server = Server::new(Via::Socket, None, nothing());
        tokio::spawn(serve_hooks(listener, server, Limits::default()));
        tokio::time::sleep(Duration::from_secs(10)).await;
        let tries = tries.load(Ordering::SeqCst);
        assert!((2..=101).contains(&tries), "{tries}");
        let lines = crate::util::shown_with(error);
        assert!((1..=3).contains(&lines.len()), "{lines:?}");
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test]
    async fn the_hook_socket_answers_after_connections_that_could_not_be_taken() {
        let dir = tempfile::tempdir().unwrap();
        let socket = hook_socket_of(dir.path(), 7741);
        let listener = Flaky::new(LocalListener::bind(&socket).unwrap(), 3, "no file descriptor is left");
        let server = Server::new(Via::Socket, None, nothing());
        tokio::spawn(serve_hooks(listener, server, Limits::default()));
        assert!(is_answered(&socket, Duration::from_secs(5)).await);
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test]
    async fn a_connection_that_does_not_send_its_headers_in_time_is_closed() {
        assert_eq!(Limits::default().header_wait, Duration::from_secs(10));
        assert_eq!(Limits::default().connections, 256);
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            header_wait: Duration::from_secs(1),
            ..Limits::default()
        };
        let (socket, _held) = holding_server(dir.path(), limits).await;
        let mut silent = LocalStream::connect(&socket).await.unwrap();
        let mut half = LocalStream::connect(&socket).await.unwrap();
        half.write_all(b"POST /hooks HTTP/1.1\r\nhost: x\r\n").await.unwrap();
        assert_eq!(until_closed(&mut silent, Duration::from_millis(200)).await, None);
        assert_eq!(until_closed(&mut half, Duration::from_millis(200)).await, None);
        assert!(until_closed(&mut silent, Duration::from_secs(5)).await.is_some());
        assert!(until_closed(&mut half, Duration::from_secs(5)).await.is_some());
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test]
    async fn a_held_hook_outlives_the_time_for_its_headers_and_gets_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            header_wait: Duration::from_millis(300),
            ..Limits::default()
        };
        let (socket, held) = holding_server(dir.path(), limits).await;
        let body = r#"{"hook_event_name":"PermissionRequest","session_id":"s1"}"#;
        let mut c = LocalStream::connect(&socket).await.unwrap();
        // Without "connection: close": the server closes it after the answer by itself.
        let request = format!(
            "POST /hooks HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        c.write_all(request.as_bytes()).await.unwrap();
        wait_for_held(&held, 1).await;
        tokio::time::sleep(Duration::from_millis(900)).await;
        let reply = held.lock().unwrap().remove(0);
        reply.send(Some(json!({ "allowed": true }))).unwrap();
        let said = until_closed(&mut c, Duration::from_secs(5)).await.unwrap();
        assert!(said.ends_with(r#"{"allowed":true}"#), "{said}");
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test]
    async fn held_hooks_do_not_count_against_the_connections_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            connections: 2,
            header_wait: Duration::from_secs(60),
        };
        let (socket, held) = holding_server(dir.path(), limits).await;
        let permission = json!({ "hook_event_name": "PermissionRequest", "session_id": "s1" });
        let _first = post(&socket, &permission).await;
        let _second = post(&socket, &permission).await;
        wait_for_held(&held, 2).await;
        assert!(is_answered(&socket, Duration::from_secs(5)).await);
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test]
    async fn a_hook_past_the_connections_at_once_waits_for_one_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let limits = Limits {
            connections: 2,
            header_wait: Duration::from_secs(60),
        };
        let (socket, _held) = holding_server(dir.path(), limits).await;
        let first = LocalStream::connect(&socket).await.unwrap();
        assert!(is_answered(&socket, Duration::from_secs(5)).await);
        let _second = LocalStream::connect(&socket).await.unwrap();
        let stop: Value = serde_json::from_str(STOP).unwrap();
        let mut third = post(&socket, &stop).await;
        assert_eq!(until_closed(&mut third, Duration::from_millis(500)).await, None);
        drop(first);
        let said = until_closed(&mut third, Duration::from_secs(5)).await.unwrap();
        assert!(said.starts_with("HTTP/1.1 200 OK\r\n"), "{said}");
    }

    // 4rtofl/Gasho.Daemon#410: what is told to Claude with a message, asked at /prompt.
    #[tokio::test]
    async fn the_prompt_hook_is_answered_at_once_with_what_is_told_with_the_message() {
        let on: OnReceived = Arc::new(|r| match r {
            Received::Prompt(p) if p["session_id"] == "s1" => Some(Hold::answered(json!({ "told": true }))),
            _ => None,
        });
        let dir = tempfile::tempdir().unwrap();
        let socket = hook_socket_of(dir.path(), 7741);
        start_hook_socket(&socket, None, on).await.unwrap();
        for (path, id, answer) in [
            ("/prompt", "s1", r#"{"told":true}"#),
            ("/prompt", "s2", ""),
            ("/hooks", "s1", ""),
        ] {
            let hook = json!({ "hook_event_name": "UserPromptSubmit", "session_id": id });
            let c = post_on(LocalStream::connect(&socket).await.unwrap(), path, &hook).await;
            assert_eq!(body_of(c).await, answer, "{path} {id}");
        }
    }

    // hooks.test.ts:105
    #[tokio::test]
    async fn hook_server_answers_a_pre_tool_use_only_when_on_pre_tool_use_says_claude_code_goes_on_with_the_tool_call_then()
     {
        let answers = Arc::new(Mutex::new(Vec::<oneshot::Sender<Option<Value>>>::new()));
        let on: OnReceived = {
            let answers = answers.clone();
            Arc::new(move |r| {
                let Received::Hook(p) = r else { return None };
                if p["hook_event_name"] != "PreToolUse" {
                    return None;
                }
                let (tx, rx) = oneshot::channel();
                answers.lock().unwrap().push(tx);
                Some(Hold {
                    reply: rx,
                    dropped: None,
                })
            })
        };
        let dir = tempfile::tempdir().unwrap();
        let socket = hook_socket_of(dir.path(), 7741);
        start_hook_socket(&socket, None, on).await.unwrap();
        let mut c = post(
            &socket,
            &json!({ "hook_event_name": "PreToolUse", "session_id": "s1", "tool_use_id": "t1" }),
        )
        .await;
        while answers.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut buf = [0u8; 1];
        let early = tokio::time::timeout(Duration::from_millis(50), c.read(&mut buf)).await;
        assert!(early.is_err(), "answered before it was told to");
        answers.lock().unwrap().remove(0).send(None).unwrap();
        let mut out = String::new();
        c.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK\r\n"), "{out}");
        assert_eq!(out.split("\r\n\r\n").nth(1), Some(""));
    }

    // hooks.test.ts:152
    #[test]
    fn installed_hook_events_lists_the_events_sent_to_gasho_so_an_install_without_permission_request_can_be_told_apart()
    {
        let program = Path::new("/h/d/current/gasho-daemon");
        let http = json!({ "type": "http", "url": "http://127.0.0.1:7741/hooks" });
        let relay = json!({ "type": "command", "command": relay_command(program, 7741) });
        let text = json!({
            "hooks": {
                "Stop": [{ "hooks": [relay] }],
                "PreToolUse": [{ "hooks": [{ "type": "command", "command": "x" }] }],
                "Notification": [{ "hooks": [relay] }],
                "PostToolUse": [{ "hooks": [http] }],
                // Another port's: another daemon.
                "SessionEnd": [{ "hooks": [{ "type": "command", "command": relay_command(program, 7811) }] }],
            }
        })
        .to_string();
        assert_eq!(
            installed_hook_events(&text, 7741, HookForm::Command),
            ["Stop", "Notification"]
        );
        assert_eq!(installed_hook_events(&text, 7741, HookForm::Http), ["PostToolUse"]);
        let all = json!({ "hooks": hooks_config(program, 7741) }).to_string();
        assert!(installed_hook_events(&all, 7741, HookForm::Command).contains(&"PermissionRequest".to_string()));
        assert!(installed_hook_events("not json", 7741, HookForm::Command).is_empty());
    }

    fn ev(p: Value) -> Value {
        serde_json::to_value(summarize_hook(&p, 5).unwrap()).unwrap()
    }

    #[test]
    fn summarizes_as_hooks_ts() {
        assert_eq!(
            ev(json!({"hook_event_name":"UserPromptSubmit","session_id":"s","cwd":"/w","prompt":"hi"})),
            json!({"sessionId":"s","event":"UserPromptSubmit","at":5,"cwd":"/w","summary":"hi"})
        );
        assert_eq!(
            ev(json!({"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"  <task-notification>\n…"}))["automatic"],
            json!(true)
        );
        assert_eq!(
            ev(json!({"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"<task-notifications>"}))
                .get("automatic"),
            None
        );
        assert_eq!(
            ev(
                json!({"hook_event_name":"PreToolUse","session_id":"s","tool_name":"Bash","tool_input":{"command":"ls"}})
            ),
            json!({"sessionId":"s","event":"PreToolUse","at":5,"toolName":"Bash","summary":"ls"})
        );
        assert_eq!(
            ev(json!({"hook_event_name":"Notification","session_id":"s","message":"m"})),
            json!({"sessionId":"s","event":"Notification","at":5,"summary":"m"})
        );
        assert_eq!(
            ev(json!({"hook_event_name":"StopFailure","session_id":"s","message":"m"}))["summary"],
            json!("m")
        );
        assert_eq!(
            ev(json!({"hook_event_name":"SessionEnd","session_id":"s"})),
            json!({"sessionId":"s","event":"SessionEnd","at":5})
        );
        assert_eq!(
            ev(json!({"hook_event_name":"Other","session_id":"s","cwd":""})),
            json!({"sessionId":"s","event":"Other","at":5})
        );
        assert!(summarize_hook(&json!({"hook_event_name":"Stop"}), 5).is_none());
        assert!(summarize_hook(&json!({"hook_event_name":"","session_id":"s"}), 5).is_none());
    }

    #[test]
    fn hooks_config_runs_the_relay_with_no_secret_in_it() {
        let c = hooks_config(Path::new("/h/it's/gasho-daemon"), 7741);
        assert_eq!(
            crate::js::stringify(&c["Stop"]),
            r#"[{"hooks":[{"type":"command","command":"'/h/it'\\''s/gasho-daemon' 'hooks' 'relay' 'http://127.0.0.1:7741/hooks'","timeout":5}]}]"#
        );
        assert_eq!(c["PermissionRequest"][0]["hooks"][0]["timeout"], 3600);
        let keys: Vec<&str> = c.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, HOOK_EVENTS.to_vec());
    }

    #[test]
    fn install_hooks_replaces_gashos_own_http_ones_too_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let built = Path::new("/src/Gasho.Daemon/target/release/gasho-daemon");
        let installed = Path::new("/h/d/current/gasho-daemon");
        // No file yet, nor its folder: written without a backup.
        let file = dir.path().join(".claude").join("settings.json");
        assert_eq!(install_hooks(&file, built, 7741).unwrap(), "");
        let first = std::fs::read_to_string(&file).unwrap();
        assert!(first.starts_with("{\n  \"hooks\": {\n    \"SessionEnd\": ["));
        assert!(first.ends_with("}\n"));
        assert_eq!(installed_hook_events(&first, 7741, HookForm::Command).len(), 9);
        assert!(installed_hook_events(&first, 7742, HookForm::Command).is_empty());
        // Someone else's hooks and setting stay; Gasho's earlier ones (an HTTP one with its secret, a command of another
        // path) are replaced, not added to.
        let mut v: Value = serde_json::from_str(&first).unwrap();
        v["model"] = json!("opus");
        v["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"hooks": [{"type": "command", "command": "say done"}]}));
        v["hooks"]["PermissionRequest"] = json!([{ "hooks": [{
            "type": "http", "url": "http://127.0.0.1:7741/hooks", "timeout": 3600, "headers": { "x-gasho-secret": "s3" }
        }] }]);
        v["hooks"]["PreToolUse"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "hooks": [{ "type": "http", "url": "http://127.0.0.1:7741/hooks" }] }));
        std::fs::write(&file, crate::js::stringify_pretty(&v)).unwrap();
        let backup = install_hooks(&file, installed, 7741).unwrap();
        assert!(backup.contains("settings.json.gasho-backup-"));
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            crate::js::stringify_pretty(&v)
        );
        let text = std::fs::read_to_string(&file).unwrap();
        let after: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(after["model"], "opus");
        let stop = after["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
        assert_eq!(stop[1]["hooks"][0]["command"], relay_command(installed, 7741));
        for event in HOOK_EVENTS {
            let groups = after["hooks"][event].as_array().unwrap();
            let ours = if event == "Stop" { &groups[1..] } else { &groups[..] };
            assert_eq!(
                ours,
                hooks_config(installed, 7741)[event].as_array().unwrap(),
                "{event}"
            );
        }
        assert!(installed_hook_events(&text, 7741, HookForm::Http).is_empty());
        assert!(!text.contains("s3"));
        // Taken out again: someone else's stay alone.
        assert!(!remove_hooks(&file, 7742).unwrap());
        assert!(remove_hooks(&file, 7741).unwrap());
        let left: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            left,
            json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "say done" }] }] }, "model": "opus" })
        );
        assert!(!remove_hooks(&file, 7741).unwrap());
    }

    fn set_mode(p: &Path, mode: u32) {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn put(p: &Path, text: &str, mode: u32) {
        std::fs::write(p, text).unwrap();
        set_mode(p, mode);
    }

    /// The names of the files in `dir`, in their order.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn install(settings: &Path) -> String {
        install_hooks(settings, Path::new("/h/d/current/gasho-daemon"), 7741).unwrap()
    }

    #[test]
    fn the_backup_is_for_the_user_alone_and_the_settings_keep_their_mode() {
        for was in [0o600, 0o644] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("settings.json");
            put(&file, r#"{"env":{"KEY":"k"}}"#, was);
            let backup = install(&file);
            assert_eq!(mode(Path::new(&backup)), 0o600, "{was:o}");
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), r#"{"env":{"KEY":"k"}}"#);
            assert_eq!(mode(&file), was);
        }
    }

    #[test]
    fn settings_made_anew_are_for_the_user_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".claude").join("settings.json");
        assert_eq!(install(&file), "");
        assert_eq!(mode(&file), 0o600);
        assert_eq!(names(file.parent().unwrap()), ["settings.json"]);
    }

    #[test]
    fn settings_are_not_written_through_what_is_at_the_name_of_the_file_written_aside() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let other = dir.path().join("other");
        put(&other, "theirs", 0o644);
        let aside = dir.path().join(format!("settings.json.gasho-{}", std::process::id()));
        std::os::unix::fs::symlink(&other, aside).unwrap();
        install(&file);
        assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_file());
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "theirs");
        assert_eq!(mode(&other), 0o644);
    }

    #[test]
    fn the_backups_that_are_left_are_for_the_user_alone() {
        for settings in [Some("{}"), None] {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("settings.json");
            if let Some(text) = settings {
                put(&file, text, 0o644);
            }
            let old = dir.path().join("settings.json.gasho-backup-100");
            put(&old, "old", 0o644);
            install(&file);
            assert_eq!(mode(&old), 0o600, "{settings:?}");
        }
    }

    #[test]
    fn only_the_two_newest_backups_are_left() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        put(&file, "{}", 0o644);
        // Their order as numbers is not that as texts.
        for at in [9, 100, 1000] {
            put(
                &dir.path().join(format!("settings.json.gasho-backup-{at}")),
                "old",
                0o644,
            );
        }
        // No backups of these settings.
        let others = [
            "other.json.gasho-backup-1",
            "settings.json.bak",
            "settings.json.gasho-backup-",
            "settings.json.gasho-backup-5.keep",
        ];
        for name in others {
            put(&dir.path().join(name), "theirs", 0o644);
        }
        let backup = install(&file);
        let backup = Path::new(&backup).file_name().unwrap().to_str().unwrap();
        let mut left = vec!["settings.json", "settings.json.gasho-backup-1000", backup];
        left.extend(others);
        left.sort();
        assert_eq!(names(dir.path()), left);
        for name in others {
            assert_eq!(mode(&dir.path().join(name)), 0o644, "{name}");
        }
    }

    #[test]
    fn the_backup_just_made_is_left_when_older_ones_have_later_times() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        put(&file, "{}", 0o600);
        for at in ["99999999999998", "99999999999999"] {
            put(
                &dir.path().join(format!("settings.json.gasho-backup-{at}")),
                "old",
                0o600,
            );
        }
        let backup = install(&file);
        let backup = Path::new(&backup).file_name().unwrap().to_str().unwrap();
        assert_eq!(
            names(dir.path()),
            ["settings.json", backup, "settings.json.gasho-backup-99999999999999"]
        );
    }

    #[test]
    fn a_backup_there_already_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let there = dir.path().join("settings.json.gasho-backup-1000");
        put(&there, "first", 0o600);
        let backup = keep_backup(&file, "second", 1000).unwrap();
        assert!(backup.ends_with("settings.json.gasho-backup-1001"), "{backup}");
        assert_eq!(std::fs::read_to_string(&there).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "second");
        assert_eq!(mode(Path::new(&backup)), 0o600);
    }

    #[test]
    fn settings_kept_as_a_link_are_written_where_it_leads_and_stay_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles-settings.json");
        let file = dir.path().join("settings.json");
        put(&real, "{}", 0o600);
        std::os::unix::fs::symlink(&real, &file).unwrap();
        let backup = install(&file);
        assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
        assert!(std::fs::read_to_string(&real).unwrap().contains("hooks"));
        assert_eq!(mode(&real), 0o600);
        assert_eq!(mode(Path::new(&backup)), 0o600);
    }

    #[test]
    fn relay_programs_gives_the_program_of_each_relays_hook_unquoted() {
        let one = Path::new("/h/it's/gasho-daemon");
        let mut v = json!({ "hooks": hooks_config(one, 7741) });
        v["hooks"]["Stop"] = hooks_config(Path::new("/other/gasho-daemon"), 7741)["Stop"].clone();
        v["hooks"]["Notification"] = hooks_config(Path::new("/third"), 7742)["Notification"].clone();
        let text = v.to_string();
        assert_eq!(
            relay_programs(&text, 7741),
            ["/h/it's/gasho-daemon", "/other/gasho-daemon"]
        );
        assert!(relay_programs(&json!({ "hooks": http_hooks_config(7741, None) }).to_string(), 7741).is_empty());
        assert!(relay_programs("not json", 7741).is_empty());
    }

    /// A folder of `versions` with a gasho-daemon that prints `usage` as its usage, as `help` makes it.
    fn version_with(usage: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let program = crate::install::binary_in(dir.path());
        crate::util::write_program(&program, &format!("#!/bin/sh\ncat >&2 <<'EOF'\n{usage}\nEOF\nexit 1\n"));
        dir
    }

    #[test]
    fn a_version_relays_when_its_usage_lists_hooks_relay() {
        assert!(version_relays(
            version_with("  hooks install [--settings FILE]\n  hooks relay URL   pass a hook").path()
        ));
        // 1.11 and before.
        assert!(!version_relays(
            version_with("  hooks install [--settings FILE]").path()
        ));
        // The TypeScript one (no gasho-daemon in the folder), or none.
        assert!(!version_relays(tempfile::tempdir().unwrap().path()));
    }

    #[test]
    fn hooks_back_to_http_puts_the_http_ones_with_the_secret_in_place_of_the_relays_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        // Kept with dotfiles: the link stays, the file it links to is written.
        let real = dir.path().join("dotfiles-settings.json");
        let file = dir.path().join("settings.json");
        std::os::unix::fs::symlink(&real, &file).unwrap();
        assert_eq!(hooks_back_to_http(&file, 7741, Some("s3")).unwrap(), None);
        install_hooks(&file, Path::new("/h/d/current/gasho-daemon"), 7741).unwrap();
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        v["model"] = json!("opus");
        v["hooks"]["Stop"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"hooks": [{"type": "command", "command": "say done"}]}));
        std::fs::write(&real, crate::js::stringify_pretty(&v)).unwrap();
        let backup = hooks_back_to_http(&file, 7741, Some("s3")).unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            crate::js::stringify_pretty(&v)
        );
        assert!(std::fs::symlink_metadata(&file).unwrap().file_type().is_symlink());
        let text = std::fs::read_to_string(&real).unwrap();
        let after: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(after["model"], "opus");
        assert_eq!(after["hooks"]["Stop"][0]["hooks"][0]["command"], "say done");
        let http = http_hooks_config(7741, Some("s3"));
        assert_eq!(http["Stop"][0]["hooks"][0]["headers"]["x-gasho-secret"], "s3");
        for event in HOOK_EVENTS {
            let groups = after["hooks"][event].as_array().unwrap();
            let ours = if event == "Stop" { &groups[1..] } else { &groups[..] };
            assert_eq!(ours, http[event].as_array().unwrap(), "{event}");
        }
        assert!(installed_hook_events(&text, 7741, HookForm::Command).is_empty());
        // HTTP ones already: nothing to do, and no backup.
        assert_eq!(hooks_back_to_http(&file, 7741, Some("s3")).unwrap(), None);
    }

    /// Gone back (or updated) to a version without `hooks relay`: its hooks would fail at each hook, so they are the
    /// HTTP ones again; to one with it, they stay.
    #[test]
    fn the_hooks_go_back_to_http_when_current_goes_to_a_version_without_the_relay() {
        let root = tempfile::tempdir().unwrap();
        let layout = crate::install::layout_in(root.path());
        let place = |version: &str, usage: &str| {
            let v = version_with(usage);
            std::fs::create_dir_all(&layout.versions).unwrap();
            std::fs::rename(v.path(), crate::install::version_dir(&layout, version)).unwrap();
        };
        place("1.11.2", "  hooks install [--settings FILE]");
        place("1.12.0", "  hooks relay URL");
        let file = root.path().join("settings.json");
        install_hooks(&file, &crate::install::binary_in(&layout.current), 7741).unwrap();
        let logged = Mutex::new(Vec::<String>::new());
        let log = |s: &str| logged.lock().unwrap().push(s.into());
        crate::self_update::switch_to(&layout, "1.12.0").unwrap();
        fit_hooks(&layout, &file, 7741, None, &log);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(installed_hook_events(&text, 7741, HookForm::Command).len(), 9);
        assert!(logged.lock().unwrap().is_empty());
        crate::self_update::switch_to(&layout, "1.11.2").unwrap();
        fit_hooks(&layout, &file, 7741, Some("s3"), &log);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(installed_hook_events(&text, 7741, HookForm::Command).is_empty());
        assert_eq!(installed_hook_events(&text, 7741, HookForm::Http).len(), 9);
        assert!(text.contains("s3"));
        assert!(logged.lock().unwrap()[0].starts_with("1.11.2 has no `hooks relay`"));
    }

    /// The hooks' command: what the hook server answers it is what Claude Code reads; it sends the secret, and gives
    /// nothing back when the server refuses it or is away.
    #[tokio::test]
    async fn the_relay_passes_a_hook_and_its_answer_with_the_secret() {
        let answer = json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } });
        let got = Arc::new(Mutex::new(Vec::<Value>::new()));
        let on: OnReceived = {
            let (got, answer) = (got.clone(), answer.clone());
            Arc::new(move |r| {
                let Received::Hook(p) = r else { return None };
                got.lock().unwrap().push(p.clone());
                if p["hook_event_name"] != "PermissionRequest" {
                    return None;
                }
                let (tx, rx) = oneshot::channel();
                tx.send(Some(answer.clone())).unwrap();
                Some(Hold {
                    reply: rx,
                    dropped: None,
                })
            })
        };
        let dir = tempfile::tempdir().unwrap();
        let socket = hook_socket_of(dir.path(), 7741);
        start_hook_socket(&socket, Some("s3".into()), on).await.unwrap();
        let send = |input: &'static str, secret: Option<&'static str>| {
            let socket = socket.clone();
            tokio::task::spawn_blocking(move || relay(&socket, input.as_bytes(), secret))
        };
        let reply = send(
            r#"{"hook_event_name":"PermissionRequest","session_id":"s1"}"#,
            Some("s3"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&reply).unwrap(), answer);
        let reply = send(r#"{"hook_event_name":"Stop","session_id":"s1"}"#, Some("s3"))
            .await
            .unwrap();
        assert_eq!(reply, Some(Vec::new()));
        assert_eq!(got.lock().unwrap().len(), 2);
        assert_eq!(got.lock().unwrap()[1]["hook_event_name"], "Stop");
        // Without the secret: refused (401), and not passed on.
        assert_eq!(send("{}", None).await.unwrap(), None);
        assert_eq!(got.lock().unwrap().len(), 2);
        let away = hook_socket_of(dir.path(), 7811);
        let none = tokio::task::spawn_blocking(move || relay(&away, b"{}", None))
            .await
            .unwrap();
        assert_eq!(none, None);
    }
}
