// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-terminal-host prompt-hook <socket>` run as Claude Code runs the hook of a message, against a Unix socket
// standing in for gasho-daemon's hook server (4rtofl/Gasho.Daemon#410).
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A folder in /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = PathBuf::from("/tmp").join(format!("gasho-prompt-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads one HTTP request.
fn request(c: &mut impl Read) -> String {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = c.read(&mut buf).unwrap_or(0);
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        let whole = text.find("\r\n\r\n").is_some_and(|at| {
            let length = text
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            got.len() >= at + 4 + length
        });
        if n == 0 || whole {
            return text;
        }
    }
}

/// A hook server in `dir` that answers each request with `status` and `body`: its socket, and what it was sent.
fn server(dir: &Dir, status: &str, body: &str) -> (String, Arc<Mutex<Vec<String>>>) {
    let socket = dir.0.join("hooks.sock");
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let keep = got.clone();
    let answer = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    thread::spawn(move || {
        for mut c in listener.incoming().flatten() {
            keep.lock().unwrap().push(request(&mut c));
            let _ = c.write_all(answer.as_bytes());
        }
    });
    (socket.to_string_lossy().into_owned(), got)
}

/// What the hook prints of `payload`, run with `to`; it always ends well.
fn hook(to: &str, payload: &Value) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gasho-terminal-host"))
        .args(["prompt-hook", to])
        .env_clear()
        .env("GASHO_STATUSLINE_SECRET", "s3cret")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

/// A message, as Claude Code gives it to the hook.
fn payload() -> Value {
    json!({ "session_id": "s1", "hook_event_name": "UserPromptSubmit", "prompt": "直して" })
}

/// What gasho-daemon tells with a message (Daemon::told_with_prompt).
fn told(what: Value) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": what } })
}

#[test]
fn a_message_goes_to_prompt_with_the_secret_and_what_is_told_with_it_is_printed() {
    let dir = Dir::new("told");
    let (socket, got) = server(&dir, "200 OK", &told(json!("短く")).to_string());
    let printed = hook(&socket, &payload());
    assert_eq!(serde_json::from_str::<Value>(&printed).unwrap(), told(json!("短く")));
    let got = got.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].starts_with("POST /prompt HTTP/1.1\r\n"), "{}", got[0]);
    assert!(got[0].contains("X-Gasho-Secret: s3cret\r\n"));
    let body = got[0].split("\r\n\r\n").nth(1).unwrap();
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), payload());
}

/// Claude Code tells Claude whatever this hook prints, and "decision": "block" keeps the message from Claude.
#[test]
fn nothing_but_what_is_told_with_a_message_is_printed() {
    let dir = Dir::new("only");
    let printed = |status: &str, body: &str| {
        let (socket, _) = server(&dir, status, body);
        hook(&socket, &payload())
    };
    let mut more = told(json!("短く"));
    more["decision"] = json!("block");
    more["hookSpecificOutput"]["sessionTitle"] = json!("x");
    let out = printed("200 OK", &more.to_string());
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), told(json!("短く")));

    for other in [
        told(json!(1)),
        json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "additionalContext": "x" } }),
        json!({ "decision": "block", "reason": "x" }),
        json!("text"),
    ] {
        assert_eq!(printed("200 OK", &other.to_string()), "", "{other}");
    }
    assert_eq!(printed("200 OK", ""), "");
    assert_eq!(printed("200 OK", "not json"), "");
    assert_eq!(printed("403 Forbidden", &told(json!("短く")).to_string()), "");
}

/// The message waits for this hook: it goes on without gasho-daemon, also when that does not answer.
#[test]
fn without_an_answer_nothing_is_printed_before_claude_codes_own_limit() {
    let dir = Dir::new("away");
    let socket = dir.0.join("hooks.sock");
    let to = socket.to_string_lossy().into_owned();
    assert_eq!(hook(&to, &payload()), "");
    let _silent = UnixListener::bind(&socket).unwrap();
    let start = Instant::now();
    assert_eq!(hook(&to, &payload()), "");
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}
