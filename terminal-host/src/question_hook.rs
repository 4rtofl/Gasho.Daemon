// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The PermissionRequest hook of the sessions gasho-daemon starts, for Claude's questions, in Rust: what
// question-hook.ts in 4rtofl/Gasho.Legacy's apps/daemon/src does (`gasho-terminal-host question-hook <socket>`, with
// the question as JSON on stdin). It passes that to gasho-daemon's hook server on `socket`, waits until the question is
// answered in Gasho (up to the hook's timeout, an hour), and prints the answer to that question, and nothing else of
// the reply. It prints nothing when gasho-daemon is away or gives no decision: Claude Code's own dialog then stays. A
// command, not an HTTP hook: on a machine with Claude Code's sandbox on, HTTP hooks to 127.0.0.1 were answered 403 and
// never reached gasho-daemon (2.1.332).
use std::env;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Instant;

use serde_json::{Map, Value, json};

use crate::statusline_relay::send_request;

pub fn run(socket: String) {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let Ok(question) = serde_json::from_slice::<Value>(&input) else {
        return;
    };
    let secret = env::var("GASHO_STATUSLINE_SECRET").ok().filter(|s| !s.is_empty());
    let body = String::from_utf8_lossy(&input);
    if let Some(answer) =
        ask(Path::new(&socket), "/hooks", &body, secret.as_deref(), None).and_then(|r| answer_to(&question, &r))
    {
        let mut out = io::stdout();
        let _ = out.write_all(answer.to_string().as_bytes());
        let _ = out.flush();
    }
}

/// The body of the hook server's answer to `body` at `path` when it is a 200, else None. With no `deadline`, it waits
/// until Claude Code ends the hook at its timeout.
pub fn ask(socket: &Path, path: &str, body: &str, secret: Option<&str>, deadline: Option<Instant>) -> Option<Vec<u8>> {
    let mut stream = send_request(socket, path, body, secret, deadline).ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).ok()?;
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&answer[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next()?.split(' ').nth(1)?;
    if status != "200" {
        return None;
    }
    let body = &answer[end + 4..];
    let length = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())
            .flatten()
    });
    Some(match length {
        Some(n) => body[..n.min(body.len())].to_vec(),
        None => body.to_vec(),
    })
}

/// What Claude Code is given of `reply` to `question` (the hook's payload): the answers to its questions with the input
/// it was sent with, or the refusal with its message (PermissionRequests::answer in daemon/src/permissions.rs). None
/// when the reply is neither.
fn answer_to(question: &Value, reply: &[u8]) -> Option<Value> {
    let reply = serde_json::from_slice::<Value>(reply).ok()?;
    let output = reply.get("hookSpecificOutput")?;
    if output.get("hookEventName")? != "PermissionRequest" {
        return None;
    }
    let decision = output.get("decision")?;
    let decision = match decision.get("behavior")?.as_str()? {
        "allow" => {
            let mut sent = question.get("tool_input")?.as_object()?.clone();
            sent.remove("answers");
            let mut input = decision.get("updatedInput")?.as_object()?.clone();
            let answers = input.remove("answers")?;
            if input != sent || !answers_fit(&sent, &answers) {
                return None;
            }
            sent.insert("answers".into(), answers);
            json!({ "behavior": "allow", "updatedInput": sent })
        }
        "deny" => {
            let mut deny = json!({ "behavior": "deny" });
            if let Some(m) = decision.get("message").filter(|m| m.is_string()) {
                deny["message"] = m.clone();
            }
            if let Some(i) = decision.get("interrupt").filter(|i| i.is_boolean()) {
                deny["interrupt"] = i.clone();
            }
            deny
        }
        _ => return None,
    };
    Some(json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision } }))
}

/// Whether `answers` are a text for some of the questions of `input`, each by its question.
fn answers_fit(input: &Map<String, Value>, answers: &Value) -> bool {
    let Some(questions) = input.get("questions").and_then(Value::as_array) else {
        return false;
    };
    let asked = |q: &str| {
        questions
            .iter()
            .any(|x| x.get("question").and_then(Value::as_str) == Some(q))
    };
    answers
        .as_object()
        .is_some_and(|a| !a.is_empty() && a.iter().all(|(q, v)| v.is_string() && asked(q)))
}
