// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-terminal-host question-hook <socket>` run as Claude Code runs the hook of its questions, against a Unix socket
// standing in for gasho-daemon's hook server (4rtofl/Gasho.Epic#1425).
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// A folder in /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = PathBuf::from("/tmp").join(format!("gasho-question-{}-{name}", std::process::id()));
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
        .args(["question-hook", to])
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

/// Claude's question, as Claude Code gives it to the hook.
fn payload() -> Value {
    json!({
        "session_id": "s1",
        "hook_event_name": "PermissionRequest",
        "tool_name": "AskUserQuestion",
        "tool_input": question(),
    })
}

fn question() -> Value {
    json!({
        "questions": [
            { "question": "どちらにしますか？", "header": "形", "options": [{ "label": "A" }, { "label": "B" }], "multiSelect": false },
            { "question": "いつ？", "header": "時", "options": [{ "label": "今日" }, { "label": "明日" }], "multiSelect": false },
        ],
    })
}

/// What gasho-daemon answers with `decision` (daemon/src/permissions.rs).
fn decided(decision: Value) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } })
}

/// The answer to the question: its input with the answers.
fn answered() -> Value {
    let mut input = question();
    input["answers"] = json!({ "どちらにしますか？": "B", "いつ？": "来週" });
    decided(json!({ "behavior": "allow", "updatedInput": input }))
}

#[test]
fn the_question_goes_to_the_socket_with_the_secret_and_its_answer_or_the_refusal_is_printed() {
    let dir = Dir::new("answer");
    let (socket, got) = server(&dir, "200 OK", &answered().to_string());
    let printed = hook(&socket, &payload());
    assert_eq!(serde_json::from_str::<Value>(&printed).unwrap(), answered());
    {
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].starts_with("POST /hooks HTTP/1.1\r\n"), "{}", got[0]);
        assert!(got[0].contains("X-Gasho-Secret: s3cret\r\n"));
        let body = got[0].split("\r\n\r\n").nth(1).unwrap();
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), payload());
    }

    let refused =
        decided(json!({ "behavior": "deny", "message": "The user denied this in Gasho.", "interrupt": true }));
    let (socket, _) = server(&dir, "200 OK", &refused.to_string());
    assert_eq!(
        serde_json::from_str::<Value>(&hook(&socket, &payload())).unwrap(),
        refused
    );

    // Answered elsewhere, and refused by the hook server: nothing.
    let (socket, _) = server(&dir, "200 OK", "");
    assert_eq!(hook(&socket, &payload()), "");
    let (socket, _) = server(&dir, "401 Unauthorized", &answered().to_string());
    assert_eq!(hook(&socket, &payload()), "");
}

#[test]
fn only_the_answer_to_the_question_sent_is_printed() {
    let dir = Dir::new("only");
    let printed = |body: &Value| {
        let (socket, _) = server(&dir, "200 OK", &body.to_string());
        hook(&socket, &payload())
    };

    // What comes besides the answer is left out.
    let mut more = answered();
    more["systemMessage"] = json!("x");
    more["hookSpecificOutput"]["additionalContext"] = json!("x");
    more["hookSpecificOutput"]["decision"]["updatedPermissions"] =
        json!([{ "type": "setMode", "mode": "default", "destination": "session" }]);
    more["hookSpecificOutput"]["decision"]["message"] = json!("x");
    assert_eq!(serde_json::from_str::<Value>(&printed(&more)).unwrap(), answered());

    // An input other than the question's with its answers: nothing.
    let with = |change: fn(&mut Value)| {
        let mut v = answered();
        change(&mut v["hookSpecificOutput"]["decision"]["updatedInput"]);
        v
    };
    for other in [
        with(|i| i["questions"][0]["question"] = json!("別の質問")),
        with(|i| i["more"] = json!(1)),
        with(|i| i["answers"] = json!({ "別の質問": "A" })),
        with(|i| i["answers"] = json!({})),
        with(|i| i["answers"] = json!({ "いつ？": ["今日"] })),
        with(|i| drop(i.as_object_mut().unwrap().remove("answers"))),
    ] {
        assert_eq!(printed(&other), "", "{other}");
    }

    // No answer to a question: nothing.
    for other in [
        decided(json!({ "behavior": "allow" })),
        decided(json!({ "behavior": "other" })),
        json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow" } }),
        json!({ "decision": "approve" }),
        json!("text"),
    ] {
        assert_eq!(printed(&other), "", "{other}");
    }
    let (socket, _) = server(&dir, "200 OK", "not json");
    assert_eq!(hook(&socket, &payload()), "");
}

#[test]
fn without_the_socket_nothing_is_printed_and_nothing_is_sent_to_a_port() {
    let dir = Dir::new("away");
    let port = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/hooks", port.local_addr().unwrap().port());
    let missing = dir.0.join("hooks.sock").to_string_lossy().into_owned();
    assert_eq!(hook(&missing, &payload()), "");
    // The URL that the hook of an older version was given.
    assert_eq!(hook(&url, &payload()), "");
    port.set_nonblocking(true).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert!(port.accept().is_err());
}
